//! The OpenAI-compatible API for the fleet.
//!
//! One listener serves `POST /v1/chat/completions` behind an API key and
//! `GET /v1/models` behind the same key. `GET /healthz` takes no key. It also
//! serves the built user interface when `--ui-dir` is set, and it falls back to
//! `index.html` so that the Vue router owns the client routes. A browser origin
//! can call the API only when `--allow-origin` lists it. The HTTP parsing is
//! hand written over [`tokio::net::TcpStream`], in the same style as the
//! provider client.
//!
//! The listener stays on loopback by default. A non-loopback address needs
//! TLS, because a plaintext API key crosses the network where any hop can read
//! it.

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aerie_core::{AerieError, Result};
use aerie_llm::Config;
use aerie_openai_api::{
    ApiError, ApiErrorCode, ChatCompletion, ChatCompletionChunk, EmbeddingRequest,
    EmbeddingResponse, MAX_BODY_BYTES, MODEL_NAME, Model, ModelList, RequestError, ToolCall,
    parse_request,
};
use aerie_policy::{CapabilitySet, PolicyBundle};
use aerie_protocol::messages::DesktopOpen;
use aerie_store::Store;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::AnyPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// The chat path. A request to another path is not found.
pub const CHAT_PATH: &str = "/v1/chat/completions";

/// The header the launching window sends with its per-launch secret.
///
/// The secret is generated in memory by the desktop application when it starts its embedded hub,
/// handed to the hub through [`Options::owner_secret`], and never persisted or shown. It is the
/// window's proof that a loopback request is the owner (ADR 0069).
pub const OWNER_SECRET_HEADER: &str = "x-aerie-owner-secret";

/// The header the broadcast process sends its read-only broadcast token with.
///
/// The broadcast process is not the window and holds no owner authority: `/window/scene` accepts
/// this token, checked against the stored broadcast token, so revocation and rotation still
/// apply. The desktop's optional GL orbit child is the window's child and presents the window
/// secret instead (ADR 0069).
pub const BROADCAST_TOKEN_HEADER: &str = "x-aerie-broadcast-token";

/// The read-only scene the separate broadcast process polls.
pub const SCENE_PATH: &str = "/window/scene";

/// The header a window names the bot a message is for.
///
/// The body carries a model and a conversation; it does not say which **bot** is answering, because
/// OpenAI's shape has no room for one. A header is the same choice the model pin made (ADR 0038): a
/// fact about this call that the hub reads and the provider never sees. It is honoured only from
/// the window on this machine, where the person choosing is the person paying.
const BOT_HEADER: &str = "x-aerie-bot";

/// The header a window names the stored conversation a turn belongs to.
///
/// It is what puts a subtask the turn delegates under the conversation the person is reading. Like
/// the bot header it is honoured only from this machine: a remote agent key cannot file work into a
/// conversation it does not own.
const CONVERSATION_HEADER: &str = "x-aerie-conversation";

/// How long one tool call may take, before the loop stops waiting for it.
pub(crate) const TOOL_TIMEOUT_SECS: u64 = 120;

/// How long a permission card may wait for an answer before the call is refused.
///
/// Five minutes: long enough for somebody who stepped away to come back, short enough that a turn
/// nobody is watching ends instead of holding the queue until the window closes.
pub(crate) const CARD_WAIT_SECS: u64 = 300;

/// The embedding path.
const EMBEDDINGS_PATH: &str = "/v1/embeddings";

/// The queue path: what a person said while the assistant was working.
const QUEUE_PATH: &str = "/v1/queue";

/// The prefix of one queued message.
const QUEUE_ITEM_PREFIX: &str = "/v1/queue/";

/// The model list path.
const MODELS_PATH: &str = "/v1/models";

/// The prefix of one approval request. The identifier is the rest of the path.
const APPROVAL_PATH_PREFIX: &str = "/v1/approvals/";

/// The path a caller asks for a secret on.
const SECRET_REQUEST_PATH: &str = "/v1/secrets/request";

/// The prefix of the route that reports one secret request's state.
const SECRET_LEASE_PATH_PREFIX: &str = "/v1/secrets/leases/";

/// The prefix of one model path.
const MODEL_PATH_PREFIX: &str = "/v1/models/";

/// Where a peer sends a signed message.
///
/// It sits outside `/v1/`, because that namespace is the OpenAI-compatible surface and
/// a client there authenticates with an API key. A peer authenticates with a signature
/// and its key is paired in advance, so it has nothing in common with an API client
/// but the listener.
pub const FEDERATION_PATH: &str = "/federation/message";

/// The one peer operation version 1 refused: a forwarded model call (ADR 0050).
pub const PEER_PROVIDER_PATH: &str = "/federation/provider";

/// The health path. It takes no key.
pub const HEALTH_PATH: &str = "/healthz";

/// The prefix of one desktop stream. The session identifier is the rest of the path.
const DESKTOP_PATH_PREFIX: &str = "/admin/desktop/";

/// The bare WebSocket subprotocol that this route selects.
///
/// A browser rejects an upgrade when the server does not select one of the
/// subprotocols that the page offered, so this name is echoed back on every
/// successful upgrade. The ticket is never echoed.
const DESKTOP_SUBPROTOCOL: &str = "aerie.desktop";

/// The prefix of a subprotocol that carries a desktop ticket.
///
/// A browser cannot set a request header on a WebSocket, but it can name a
/// subprotocol: `new WebSocket(url, ["aerie.desktop.<ticket>"])`. This is the
/// first choice for a browser client, and [`DESKTOP_TICKET_HEADER`] is the
/// second choice for a client that can set headers directly.
const DESKTOP_SUBPROTOCOL_PREFIX: &str = "aerie.desktop.";

/// The header that carries the desktop ticket.
///
/// A native browser cannot set this header on a WebSocket, so a browser uses
/// [`DESKTOP_SUBPROTOCOL_PREFIX`] instead.
///
/// The ticket is never read from a query string. A URL lands in logs, browser
/// history, and the `Referer` header of a later request, so a bearer credential
/// in a URL is a credential that leaks without anyone making a mistake.
const DESKTOP_TICKET_HEADER: &str = "x-desktop-ticket";

/// The refusal text for a ticket that does not open the named session.
///
/// A missing, used, expired, foreign, and unknown ticket all produce this text,
/// so a caller cannot learn which one it had.
const DESKTOP_TICKET_REFUSED: &str = "the ticket is not valid for this session";

/// The largest request head that the listener reads.
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// How many streamed pieces may wait for the client to read them.
const STREAM_CHANNELS: usize = 64;

/// The time allowed to read one request.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a desktop stream may wait for the machine to open it.
///
/// The machine starts a container and waits for its VNC server to answer, which
/// takes seconds. A minute covers a cold image without leaving a viewer on a
/// stream that nothing will ever feed.
const DESKTOP_OPEN_TIMEOUT: Duration = Duration::from_secs(60);

/// The reply identifiers are unique within one process.
static REPLY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The headers that a browser may send to the API.
const CORS_ALLOW_HEADERS: &str = "authorization, content-type, x-aerie-setup-token";

/// The methods that a browser may use on the API.
const CORS_ALLOW_METHODS: &str = "GET, POST, OPTIONS";

/// The time that a browser may cache the preflight reply, in seconds.
const CORS_MAX_AGE: &str = "600";

/// The number of token characters that the audit row keeps as a key hint.
///
/// This matches the hint that the key row stores. The full token never reaches
/// the audit log.
const API_KEY_HINT_CHARS: usize = 12;

/// The bucket name the rate limiter uses for a loopback caller, which holds no key row.
///
/// The audit row names the same value, so a local request is legible as one (ADR 0032).
const LOOPBACK_KEY_ID: &str = "loopback";

/// The listener options that the command line sets.
#[derive(Clone, Default)]
pub struct Options {
    /// The built user interface directory, or `None` when the hub serves no UI.
    pub ui_dir: Option<PathBuf>,
    /// The origins that may call the API from a browser. An empty list denies
    /// every browser origin.
    pub allow_origins: Vec<String>,
    /// The requests that one key may make in a minute. Zero turns the limit off.
    pub requests_per_minute: u32,
    /// The hub data directory, which a webhook needs: it queues work through the
    /// admin channel, and the socket lives there. `None` refuses every hook.
    pub data_dir: Option<PathBuf>,
    /// Forward a chat request to the configured provider instead of planning it.
    ///
    /// ADR 0013: the provider the hub is configured with answers, under the hub's
    /// key. A client's key authenticates the client and never selects a provider.
    pub pass_through: bool,
    /// The live agent sessions, when this listener shares them with an agent listener.
    ///
    /// The window's machine read needs it to say whether the machine it names can be reached now,
    /// which no row records. A listener started on its own leaves this empty, and then nothing is
    /// reported as connected.
    pub sessions: Option<crate::session::SessionRegistry>,
    /// The per-launch secret the window that started this hub presents on its own routes.
    ///
    /// It exists in memory only and dies with the process. `None` means this listener has no
    /// window and grants no loopback owner authority at all: every loopback request is treated
    /// like a remote one and needs its own key or token (ADR 0069).
    pub owner_secret: Option<String>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("ui_dir", &self.ui_dir)
            .field("allow_origins", &self.allow_origins)
            .field("requests_per_minute", &self.requests_per_minute)
            .field("data_dir", &self.data_dir)
            .field("pass_through", &self.pass_through)
            .field("sessions", &self.sessions)
            .field(
                "owner_secret",
                &self.owner_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Generates a fresh 256-bit window secret as lowercase hex.
///
/// The desktop application calls this once per launch, hands the value to its embedded hub through
/// [`Options::owner_secret`], and keeps it in memory for its own requests (ADR 0069).
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the operating system's random source fails.
pub fn generate_owner_secret() -> Result<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AerieError::Config("the window secret could not be generated".to_owned()))?;
    Ok(aerie_core::hash::hex_encode(&bytes))
}

/// A caller that presented a valid key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Caller {
    /// The key row identifier, which is what a limit is kept for.
    pub key_id: String,
    /// The user that the key belongs to.
    pub user_id: String,
    /// The models this key may ask for. Empty means any.
    pub models: Vec<String>,
    /// The machines a tool call from this key may target. Empty means any.
    pub machines: Vec<String>,
    /// The project the key is bound to, when it is bound.
    pub project: Option<String>,
    /// True when the key may read the admin surface.
    pub admin: bool,
}

/// A token bucket for one key.
struct Bucket {
    tokens: f64,
    filled_at: std::time::Instant,
}

/// The per-key rate limiter.
///
/// Each key gets a bucket that holds [`Options::requests_per_minute`] requests
/// and refills at that rate. The state lives in this process, so a restart
/// refills every bucket: a limit that survived a restart would need a table and
/// a transaction on every request, and this control exists to stop a runaway
/// client, not to bill one.
struct Limiter {
    limit: u32,
    buckets: std::sync::Mutex<std::collections::HashMap<String, Bucket>>,
}

impl Limiter {
    fn new(limit: u32) -> Self {
        Self {
            limit,
            buckets: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Takes one token for a key. False means the key is over its limit.
    fn allow(&self, key_id: &str) -> bool {
        if self.limit == 0 {
            return true;
        }
        let capacity = f64::from(self.limit);
        let per_second = capacity / 60.0;
        let now = std::time::Instant::now();
        let Ok(mut buckets) = self.buckets.lock() else {
            // A poisoned lock is not a reason to refuse a request, and it is not
            // a reason to ignore the limit either: refuse and let the operator
            // read the log.
            tracing::error!("the rate limiter lock is poisoned; the request is refused");
            return false;
        };
        let bucket = buckets.entry(key_id.to_owned()).or_insert(Bucket {
            tokens: capacity,
            filled_at: now,
        });
        let elapsed = now.duration_since(bucket.filled_at).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * per_second).min(capacity);
        bucket.filled_at = now;
        if bucket.tokens < 1.0 {
            return false;
        }
        bucket.tokens -= 1.0;
        true
    }
}

/// One answer from a model, with the model that gave it.
///
/// The name is not decoration: a routed request does not know which model will answer until it has
/// answered, and the OpenAI shape reports the model that did. Reporting the configured one would
/// name a model that never ran.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answered {
    /// The reply text.
    pub reply: String,
    /// The tokens the provider reported.
    pub usage: aerie_llm::TokenUsage,
    /// The model that answered.
    pub model: String,
    /// The access request a paused turn is waiting on, when this reply is a pause.
    pub collaboration: Option<CollaborationPause>,
}

/// The access request a turn paused on.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CollaborationPause {
    /// The request the owner answers.
    pub request: String,
    /// The account asked.
    pub target: String,
    /// The provider that was refused.
    pub provider: String,
    /// The model that was refused.
    pub model: String,
}

/// The reply source that the listener calls after it checks a caller.
///
/// The listener takes this trait, so a test injects a fake and needs no store
/// and no provider.
pub trait Api: Send + Sync {
    /// Returns the caller for a token, or `None` when the token is not valid.
    fn caller_for_token(&self, token: &str) -> impl Future<Output = Result<Option<Caller>>> + Send;

    /// Returns the caller a loopback peer is trusted as, or `None` when it is not trusted.
    ///
    /// This is the owner of a hub that has one, and it is the answer for a request with no bearer
    /// token from the machine the hub runs on (ADR 0032). The default trusts nobody, which is what
    /// a test state wants.
    fn caller_for_loopback(&self) -> impl Future<Output = Result<Option<Caller>>> + Send {
        async { Ok(None) }
    }

    /// Asks one question for an authenticated user and returns the reply, the token usage that the
    /// provider reported, and the model that answered.
    ///
    /// `model` is the name the request carried. [`crate::route::AUTO`] asks for a route, which the
    /// production implementation answers from the caller's grants and the price table; every other
    /// name is ignored and the configured provider answers, because ADR 0013 makes the hub's
    /// configuration the destination and a client's key never a selector.
    fn ask(
        &self,
        user_id: &str,
        prompt: &str,
        model: Option<&str>,
    ) -> impl Future<Output = Result<Answered>> + Send;

    /// Asks one question with the project the caller attributed the request to.
    ///
    /// The project is a ledger fact, not a routing input: the router already applies the project's
    /// budget on its own path, and the configured provider answers whether or not one is named. A
    /// fake or a caller that knows no project keeps the default, so this exists without changing
    /// every implementation.
    fn ask_with_project(
        &self,
        user_id: &str,
        prompt: &str,
        model: Option<&str>,
        _project: Option<&str>,
    ) -> impl Future<Output = Result<Answered>> + Send {
        self.ask(user_id, prompt, model)
    }

    /// Returns one embedding vector per input.
    fn embed(
        &self,
        user_id: &str,
        input: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<f32>>>> + Send;

    /// Returns the configured model name that a reply reports.
    fn model(&self) -> &str;

    /// Returns true when this key may make a request now.
    ///
    /// The default allows every request, which is what a test fake wants. The
    /// listener asks once per authenticated request, and a refusal is answered
    /// as `429` in the OpenAI error shape.
    fn allow_request(&self, _key_id: &str) -> bool {
        true
    }

    /// Returns the store pool for the audit rows, or `None` when the caller keeps no audit log.
    ///
    /// The default keeps a test free of a store. The listener writes a row only
    /// when the pool is present.
    fn pool(&self) -> Option<&AnyPool> {
        None
    }

    /// Returns the live run-event feed, when this hub keeps one.
    ///
    /// The trace is an in-memory read the window polls; a fake or a hub with no run has none, and
    /// the route then says so instead of inventing events.
    fn trace(&self) -> Option<&crate::trace::TraceLog> {
        None
    }

    /// Returns the cancellation registry for the turns this hub is running.
    ///
    /// A fake or a hub that runs no tool loop has none, and the stop route then says there is
    /// nothing to stop rather than pretending a signal reached something.
    fn cancels(&self) -> Option<&crate::cancel::Cancels> {
        None
    }

    /// Returns the provider the running hub answers with, as `(base_url, model)`.
    ///
    /// The admin status route names it beside the provider the store holds, so a provider added
    /// after startup is visibly not in use rather than silently ignored. A test state has none.
    fn running_provider(&self) -> Option<(&str, &str)> {
        None
    }

    /// Returns the hub's data directory, where the master key may live.
    ///
    /// The security checklist names the key method, and the method is a fact about the directory
    /// rather than about the store. A test state has none, and the checklist then says the method is
    /// unknown rather than inventing one.
    fn data_dir(&self) -> Option<&std::path::Path> {
        None
    }

    /// Returns the provider that a pass-through request goes to.
    ///
    /// The base URL and the key, or `None` when this hub has no provider. A test
    /// state returns `None` and therefore refuses a pass-through request.
    fn provider_forward(&self) -> Option<(&str, &str)> {
        None
    }

    /// Returns the live agent sessions, when this listener shares them with an agent listener.
    ///
    /// The window's machine read asks this. A listener with no agent listener keeps no sessions, so
    /// the default is `None` and the read reports nothing as connected rather than guessing.
    fn sessions(&self) -> Option<&crate::session::SessionRegistry> {
        None
    }

    /// Returns where a routed pass-through request goes, or `None` when this hub cannot route.
    ///
    /// Pass-through forwards rather than planning, so the model that answers is the provider's and
    /// the hub only chooses the destination. That still needs the router: a pass-through hub with
    /// several providers has one configured and no way for `auto` to mean anything else.
    fn routed_forward(
        &self,
        user_id: &str,
        prompt: &str,
    ) -> impl Future<Output = Result<crate::route::Routed>> + Send {
        self.routed_forward_pinned(user_id, prompt, None, &[])
    }

    /// Routes one call with a model the caller named for this call only.
    ///
    /// A model in a request body is not a provider selection: ADR 0013 makes the hub's configuration
    /// the destination, and a client's key never chooses one. This exists for the one caller that is
    /// not a remote client — the window on the machine the hub runs on — where the person who pays
    /// for the tokens is choosing which model answers. The rest of the routing rules still apply.
    ///
    /// The default routes as though nothing were named, so a test state needs no change.
    fn routed_forward_pinned(
        &self,
        _user_id: &str,
        _prompt: &str,
        _pin: Option<&str>,
        _skip_keys: &[String],
    ) -> impl Future<Output = Result<crate::route::Routed>> + Send {
        async {
            Err(AerieError::Config(
                "this hub cannot route; it has no data directory or no store".to_owned(),
            ))
        }
    }
}

/// The production implementation: the store for keys and the provider for
/// replies.
struct Hub {
    pool: AnyPool,
    broker: crate::broker::Broker,
    /// The provider, when one is configured. A hub that serves only the user
    /// interface and the webhooks has none, and every model request says so
    /// instead of the listener refusing to start.
    config: Option<Config>,
    /// The hub data directory, where the master key is. A routed call needs it to open the
    /// credential of the provider it chose; a hub without one cannot route.
    data_dir: Option<PathBuf>,
    limiter: Limiter,
    /// The agent sessions, when an agent listener in this process owns them.
    sessions: Option<crate::session::SessionRegistry>,
    /// The live run events a window polls while a turn is in flight.
    trace: crate::trace::TraceLog,
    /// The stop signals for the turns this hub is running, keyed by the run id the trace names.
    cancels: crate::cancel::Cancels,
}

impl Hub {
    /// Answers a refused local route: forward it to a token-holding peer, or pause and ask.
    async fn route_refused(
        &self,
        user_id: &str,
        prompt: &str,
        error: AerieError,
    ) -> Result<Answered> {
        if let Ok(Some(answered)) = self.forward_to_peer(user_id, prompt).await {
            return Ok(answered);
        }
        self.paused_answer(user_id, error).await
    }

    /// Retires a key the provider refused and says whether the call should try another.
    async fn retire_refused_key(
        &self,
        error: &AerieError,
        key_id: Option<&str>,
        skip: &mut Vec<String>,
        last_error: &mut Option<AerieError>,
    ) -> bool {
        // A provider refusing the key is the pool's question, not the person's: quarantine this key
        // for a quarter of an hour and try another. Any other failure is the caller's.
        if !crate::route::key_refused(error) {
            return false;
        }
        let Some(key_id) = key_id else {
            return false;
        };
        crate::route::retire_key(&self.pool, key_id, error.message(), skip).await;
        *last_error = Some(AerieError::PolicyDenied(error.message().to_owned()));
        true
    }

    /// Forwards one ordinary call to a paired installation that granted this hub a token.
    ///
    /// The token is opened here and presented in the request's Authorization header; the paying hub
    /// checks it, calls its provider with its own credential, and charges its grant. The reply and
    /// the provider's usage are stored here as a turn, because from the caller's side this is a
    /// normal answer that happened elsewhere. `None` means no token covers the call, or the peer
    /// refused: the caller then pauses or reports the original refusal.
    async fn forward_to_peer(&self, user_id: &str, prompt: &str) -> Result<Option<Answered>> {
        let Some(data_dir) = self.data_dir.as_ref() else {
            return Ok(None);
        };
        let now = aerie_core::now_unix();
        let Some((token, sealed)) = aerie_store::peer_tokens::first_active(
            &self.pool,
            aerie_store::grants::Purpose::General,
            now,
        )
        .await?
        else {
            return Ok(None);
        };
        let peer = aerie_store::federation::peer(&self.pool, &token.peer_hub_id).await?;
        if peer.revoked {
            return Ok(None);
        }
        let sealer = crate::secrets::sealer_for(&self.pool, data_dir).await?;
        let presentable = sealer.open(&sealed)?.expose().to_owned();
        let model = token.models.first().cloned().unwrap_or_default();
        if model.is_empty() {
            return Ok(None);
        }
        let (target, base_path) = crate::federation::split_endpoint(&peer.endpoint)?;
        let path = format!("{}{PEER_PROVIDER_PATH}", base_path.trim_end_matches('/'));
        let body = serde_json::json!({
            "model": model,
            "messages": [{ "role": "user", "content": prompt }],
        });
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| AerieError::Invalid(format!("the forwarded call: {e}")))?;
        let authorization = format!("Authorization: Bearer {presentable}");
        let request = crate::http::post_request(
            &target,
            &path,
            &[("Authorization", authorization.as_str())],
            "application/json",
            &bytes,
        )?;
        let answer =
            crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
        if answer.status != 200 {
            return Ok(None);
        }
        let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&answer.body) else {
            return Ok(None);
        };
        let reply = parsed["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if reply.is_empty() {
            return Ok(None);
        }
        let usage = aerie_llm::TokenUsage {
            input_tokens: parsed["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            output_tokens: parsed["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        };
        // Store the question and the answer as this installation's turn: the transcript a person
        // reads is theirs, even when the model ran on a peer.
        if let Ok(conversation) = crate::ask::resolve(&self.pool, user_id, None, prompt).await {
            let _ =
                aerie_store::conversations::append(&self.pool, &conversation, "user", prompt, 0)
                    .await;
            let _ = aerie_store::conversations::append(
                &self.pool,
                &conversation,
                "assistant",
                &reply,
                i64::try_from(usage.output_tokens).unwrap_or(i64::MAX),
            )
            .await;
        }
        let _ = aerie_store::append_audit(
            &self.pool,
            Some(user_id),
            None,
            "routing.peer_forwarded",
            &serde_json::json!({
                "peer": peer.id,
                "fingerprint": peer.fingerprint,
                "grant": token.grant_id,
                "provider": token.provider,
                "model": model,
                "input_tokens": usage.input_tokens,
                "output_tokens": usage.output_tokens,
            }),
        )
        .await;
        Ok(Some(Answered {
            reply,
            usage,
            model,
            collaboration: None,
        }))
    }

    /// Turns a refused route into a paused turn when a missing grant is the reason.
    ///
    /// The request the router writes is what the owner answers; the reply says so in one sentence
    /// and spends nothing. A refusal that is not about a grant keeps its own sentence.
    async fn paused_answer(&self, user_id: &str, error: AerieError) -> Result<Answered> {
        if matches!(error, AerieError::PolicyDenied(_))
            && let Ok(Some(asked)) = crate::collaboration::request_missing_grant(
                &self.pool,
                user_id,
                aerie_store::grants::Purpose::General,
            )
            .await
        {
            return Ok(Answered {
                reply: format!(
                    "This call needs {}'s {} provider, and there is no grant for it yet. I have \
                     asked {} for access; the request is in Settings → Teams. This answer resumes \
                     by itself when it is allowed.",
                    asked.target, asked.provider, asked.target
                ),
                usage: aerie_llm::TokenUsage::default(),
                model: "none".to_owned(),
                collaboration: Some(CollaborationPause {
                    request: asked.request,
                    target: asked.target,
                    provider: asked.provider,
                    model: asked.model,
                }),
            });
        }
        Err(error)
    }

    fn new(
        pool: AnyPool,
        config: Option<Config>,
        requests_per_minute: u32,
        data_dir: Option<PathBuf>,
    ) -> Self {
        let trace = crate::trace::TraceLog::persistent(pool.clone());
        Self {
            pool,
            broker: crate::broker::Broker::new(),
            config,
            data_dir,
            limiter: Limiter::new(requests_per_minute),
            sessions: None,
            trace,
            cancels: crate::cancel::Cancels::new(),
        }
    }

    /// Answers one call by choosing a provider from the caller's grants.
    ///
    /// The choice is recorded before the reply is returned, so a route that spends money is in the
    /// chain whether or not the provider answers. A failed audit write is a warning: the reply is
    /// not lost because the log is busy, and the provider call has its own row.
    async fn ask_routed(
        &self,
        user_id: &str,
        prompt: &str,
        project: Option<&str>,
    ) -> Result<Answered> {
        let Some(data_dir) = self.data_dir.as_ref() else {
            return Err(AerieError::Config(
                "a routed call needs the hub data directory, because the credential of the chosen \
                 provider is sealed with the master key that lives there"
                    .to_owned(),
            ));
        };
        let day = crate::cli::utc_day(aerie_core::now_unix());
        let limits = aerie_store::routing::limits_for(prompt);
        let mut skip: Vec<String> = Vec::new();
        let mut last_error: Option<AerieError> = None;
        // A key that answers 401, 403, or 429 is quarantined and the call moves to the next key of the
        // same provider. Three attempts is enough for a small pool and bounded for a broken one.
        for _ in 0..crate::route::MAX_KEY_ATTEMPTS {
            let routed = match crate::route::choose_pinned(
                &self.pool,
                data_dir,
                user_id,
                aerie_store::grants::Purpose::General,
                &day,
                &limits,
                None,
                &skip,
            )
            .await
            {
                Ok(routed) => routed,
                // No local route: if this hub holds a peer's grant token for an ordinary call, the
                // call goes there. Otherwise the turn pauses and asks, as before.
                Err(error) => return self.route_refused(user_id, prompt, error).await,
            };
            // The gate is the same rule the configured path uses: a credential that belongs to
            // another account is charged to a grant. Here the chosen provider is usually somebody
            // else's, which is exactly the case the gate exists for.
            let gate = routed
                .provider
                .owner_user_id
                .as_deref()
                .filter(|owner| *owner != user_id)
                .map(|_| crate::provider::Gate {
                    pool: &self.pool,
                    user_id,
                    provider_name: &routed.provider.name,
                    purpose: aerie_store::grants::Purpose::General,

                    day: &day,
                });
            let model = routed.choice.model.clone();
            // The pool key and the provider are captured before the config is moved, because the
            // usage row names both and the key may be `None` for a provider with no pool.
            let key_id = routed.key_id.clone();
            let call_id = routed.call_id.clone();
            let provider_id = routed.provider.id.clone();
            let provider_name = routed.provider.name.clone();
            // The chat path asks for no level, so the model's record supplies its default and the
            // clamp keeps the request inside what the model supports.
            let mut config = routed.config;
            config.reasoning_effort =
                crate::reasoning::resolve(&self.pool, &provider_id, &model, None, false).await?;
            let provider = crate::provider::Context {
                broker: &self.broker,
                key: crate::broker::InstanceKey::new("api", "routed"),
                pace: crate::broker::Pace::default(),
                gate: gate.as_ref(),
                config,
            };
            let context = crate::ask::Context {
                provider: &provider,
                pool: &self.pool,
                owner_user_id: user_id,
            };
            // The row exists while the call runs, so the dashboard and the hub badge show a live
            // estimate; the provider's report replaces it in place when the call ends. A retry is
            // another row, because it is another call.
            let call = UsageCall::begin(
                &self.pool,
                user_id,
                None,
                project,
                Some(&provider_id),
                &provider_name,
                &model,
                "chat",
                &uuid::Uuid::new_v4().to_string(),
                estimate_tokens(prompt),
            )
            .await;
            let result = crate::ask::ask(&context, None, prompt.to_owned()).await;
            let (reply, usage) = match result {
                Ok(answer) => answer,
                Err(error) => {
                    call.finish_without_report(&self.pool, failure_status(&error))
                        .await;
                    if self
                        .retire_refused_key(&error, key_id.as_deref(), &mut skip, &mut last_error)
                        .await
                    {
                        continue;
                    }
                    return Err(error);
                }
            };
            call.finish(&self.pool, usage, "done").await;
            // What the pool key spent, for the cap the next selection reads and the bill a person
            // can add up per key. A failed write is a warning: the reply is not lost because the
            // ledger is busy, and the provider call has its own audit row.
            if let Some(key_id) = &key_id {
                let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
                let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
                let cost = aerie_store::prices::cost_micros(
                    &self.pool,
                    &provider_id,
                    &model,
                    input,
                    output,
                )
                .await
                .ok()
                .flatten()
                .unwrap_or(0);
                if let Err(error) = aerie_store::provider_keys::record(
                    &self.pool,
                    key_id,
                    call_id.as_deref(),
                    &aerie_store::provider_keys::Spend {
                        provider_id: &provider_id,
                        model: &model,
                        day: &day,
                        input_tokens: input,
                        output_tokens: output,
                        cost_micros: cost,
                    },
                )
                .await
                {
                    tracing::warn!(%error, "cannot record a provider key's usage");
                }
            }
            if let Err(error) = aerie_store::append_audit(
                &self.pool,
                Some(user_id),
                None,
                "routing.decided",
                &json!({
                    "purpose": aerie_store::grants::Purpose::General.as_str(),
                    "provider": routed.choice.provider,
                    "model": model,
                    "estimate_micros": routed.choice.estimate_micros,
                    "reason": routed.choice.reason.as_str(),
                    "input_tokens": limits.input_tokens,
                    "output_tokens": limits.output_tokens,
                }),
            )
            .await
            {
                tracing::warn!(%error, "cannot write the routing audit row");
            }
            return Ok(Answered {
                reply,
                usage,
                model,
                collaboration: None,
            });
        }
        Err(last_error
            .unwrap_or_else(|| AerieError::Busy("the provider keys were all tried".to_owned())))
    }

    /// Answers with the configured provider, attributing the call to `project` when it is known.
    async fn ask_configured(
        &self,
        user_id: &str,
        prompt: &str,
        model: Option<&str>,
        project: Option<&str>,
    ) -> Result<Answered> {
        if model == Some(crate::route::AUTO) {
            return self.ask_routed(user_id, prompt, project).await;
        }
        let Some(configured) = self.config.as_ref() else {
            return Err(AerieError::Config(
                "this hub has no model provider; set AERIE_BASE_URL, AERIE_MODEL, and a key, or \
                 add a provider and ask for the model `auto`"
                    .to_owned(),
            ));
        };
        // The provider context owns its configuration, and a secret key is not
        // `Clone`, so each turn builds one from the configured values.
        let config = Config {
            base_url: configured.base_url.clone(),
            api_key: aerie_llm::SecretKey::new(configured.api_key.expose()),
            model: configured.model.clone(),
            reasoning_effort: None,
            reasoning_dialect: configured.reasoning_dialect,
            tools: Vec::new(),
            headers: Vec::new(),
        };
        let mut config = config;
        // A grant gate applies when the configured credential belongs to another
        // account. The hub's own configured key needs none: ADR 0013 says a
        // pass-through request spends the hub's budget, and a grant governs a
        // member's key. The provider is matched by address because the hub's
        // configuration names an address and not a row.
        let day = crate::cli::utc_day(aerie_core::now_unix());
        let provider_row =
            aerie_store::providers::by_base_url(&self.pool, &configured.base_url).await?;
        if let Some(row) = &provider_row {
            config.reasoning_effort =
                crate::reasoning::resolve(&self.pool, &row.id, &config.model, None, false).await?;
        }
        let gate = provider_row
            .as_ref()
            .filter(|row| {
                row.owner_user_id
                    .as_deref()
                    .is_some_and(|owner| owner != user_id)
            })
            .map(|row| crate::provider::Gate {
                pool: &self.pool,
                user_id,
                provider_name: &row.name,
                purpose: aerie_store::grants::Purpose::General,
                day: &day,
            });
        let config_model = config.model.clone();
        let provider = crate::provider::Context {
            broker: &self.broker,
            key: crate::broker::InstanceKey::new("api", "configured"),
            pace: crate::broker::Pace::default(),
            gate: gate.as_ref(),
            config,
        };
        let context = crate::ask::Context {
            provider: &provider,
            pool: &self.pool,
            owner_user_id: user_id,
        };
        let call = UsageCall::begin(
            &self.pool,
            user_id,
            None,
            project,
            provider_row.as_ref().map(|row| row.id.as_str()),
            provider_row.as_ref().map_or("", |row| row.name.as_str()),
            &config_model,
            "chat",
            &uuid::Uuid::new_v4().to_string(),
            estimate_tokens(prompt),
        )
        .await;
        let (reply, usage) = match crate::ask::ask(&context, None, prompt.to_owned()).await {
            Ok(answer) => answer,
            Err(error) => {
                call.finish_without_report(&self.pool, failure_status(&error))
                    .await;
                return Err(error);
            }
        };
        call.finish(&self.pool, usage, "done").await;
        Ok(Answered {
            reply,
            usage,
            model: config_model,
            collaboration: None,
        })
    }
}

impl Api for Hub {
    async fn caller_for_token(&self, token: &str) -> Result<Option<Caller>> {
        let Some(verified) = aerie_store::api_keys::verify(&self.pool, token).await? else {
            return Ok(None);
        };
        let project = aerie_store::projects::project_of_key(&self.pool, &verified.key_id).await?;
        Ok(Some(Caller {
            key_id: verified.key_id,
            user_id: verified.user_id,
            models: verified.models,
            machines: verified.machines,
            project,
            admin: verified.admin,
        }))
    }

    fn allow_request(&self, key_id: &str) -> bool {
        self.limiter.allow(key_id)
    }

    fn trace(&self) -> Option<&crate::trace::TraceLog> {
        Some(&self.trace)
    }

    fn cancels(&self) -> Option<&crate::cancel::Cancels> {
        Some(&self.cancels)
    }

    async fn caller_for_loopback(&self) -> Result<Option<Caller>> {
        // The owner is the account the window acts as. A hub with no owner has nobody to attribute
        // a local request to, so the answer is `None` and the route refuses (ADR 0032).
        let Ok(owner) = aerie_store::bootstrap::current_owner(&self.pool).await else {
            return Ok(None);
        };
        Ok(Some(Caller {
            // No key row exists, so the limiter is given a bucket of its own. It is not a key and
            // is not stored anywhere; the user id is what makes two accounts distinct.
            key_id: format!("{LOOPBACK_KEY_ID}:{}", owner.user_id),
            user_id: owner.user_id.to_string(),
            // A local window is the owner at a terminal: no model list, no machine list, and no
            // project budget narrow it.
            models: Vec::new(),
            machines: Vec::new(),
            project: None,
            admin: false,
        }))
    }

    async fn ask(&self, user_id: &str, prompt: &str, model: Option<&str>) -> Result<Answered> {
        self.ask_configured(user_id, prompt, model, None).await
    }

    async fn ask_with_project(
        &self,
        user_id: &str,
        prompt: &str,
        model: Option<&str>,
        project: Option<&str>,
    ) -> Result<Answered> {
        self.ask_configured(user_id, prompt, model, project).await
    }

    fn model(&self) -> &str {
        self.config
            .as_ref()
            .map_or("no-provider", |config| config.model.as_str())
    }

    async fn embed(&self, user_id: &str, input: &[String]) -> Result<Vec<Vec<f32>>> {
        let Some(configured) = self.config.as_ref() else {
            return Err(AerieError::Config(
                "this hub has no model provider, so it cannot embed; set AERIE_BASE_URL".to_owned(),
            ));
        };
        let config = Config {
            base_url: configured.base_url.clone(),
            api_key: aerie_llm::SecretKey::new(configured.api_key.expose()),
            model: configured.model.clone(),
            reasoning_effort: None,
            reasoning_dialect: configured.reasoning_dialect,
            tools: Vec::new(),
            headers: Vec::new(),
        };
        // An embedding spends the same credential a completion does, so it asks
        // the same question. This is why `embed` takes the caller: without it the
        // route would be a way to spend another member's key with no grant.
        let day = crate::cli::utc_day(aerie_core::now_unix());
        let provider_row =
            aerie_store::providers::by_base_url(&self.pool, &configured.base_url).await?;
        let gate = provider_row
            .as_ref()
            .filter(|row| {
                row.owner_user_id
                    .as_deref()
                    .is_some_and(|owner| owner != user_id)
            })
            .map(|row| crate::provider::Gate {
                pool: &self.pool,
                user_id,
                provider_name: &row.name,
                purpose: aerie_store::grants::Purpose::General,
                day: &day,
            });
        let provider = crate::provider::Context {
            broker: &self.broker,
            key: crate::broker::InstanceKey::new("api", "configured"),
            pace: crate::broker::Pace::default(),
            gate: gate.as_ref(),
            config,
        };
        crate::provider::embed(&provider, input).await
    }

    fn pool(&self) -> Option<&AnyPool> {
        Some(&self.pool)
    }

    fn provider_forward(&self) -> Option<(&str, &str)> {
        self.config
            .as_ref()
            .map(|config| (config.base_url.as_str(), config.api_key.expose()))
    }

    /// Chooses a provider for a pass-through request from the caller's grants.
    ///
    /// The credential comes from the row the router chose, not from the configured provider: the
    /// call is charged to the account the grant admits and must be made with the key that pays.
    async fn routed_forward_pinned(
        &self,
        user_id: &str,
        prompt: &str,
        pin: Option<&str>,
        skip_keys: &[String],
    ) -> Result<crate::route::Routed> {
        let Some(data_dir) = self.data_dir.as_ref() else {
            return Err(AerieError::Config(
                "a routed call needs the hub data directory, because the credential of the chosen \
                 provider is sealed with the master key that lives there"
                    .to_owned(),
            ));
        };
        let day = crate::cli::utc_day(aerie_core::now_unix());
        crate::route::choose_pinned(
            &self.pool,
            data_dir,
            user_id,
            aerie_store::grants::Purpose::General,
            &day,
            &aerie_store::routing::limits_for(prompt),
            pin,
            skip_keys,
        )
        .await
    }

    fn running_provider(&self) -> Option<(&str, &str)> {
        self.config
            .as_ref()
            .map(|config| (config.base_url.as_str(), config.model.as_str()))
    }

    fn data_dir(&self) -> Option<&std::path::Path> {
        self.data_dir.as_deref()
    }

    fn sessions(&self) -> Option<&crate::session::SessionRegistry> {
        self.sessions.as_ref()
    }
}

/// One HTTP response that the listener writes.
struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
    /// The server-sent event payloads in order. When it is `Some`, the reply is
    /// written as an event stream and `body` is empty.
    events: Option<Vec<String>>,
    /// The body bytes of a reply that arrives as they are made. When it is `Some`,
    /// the reply is written with chunked framing and `body` is empty.
    stream: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
}

/// Starts the API listener and runs until the process stops.
///
/// The model name in a request is ignored, with one exception: `auto` asks the
/// hub to choose, from the caller's grants and the price table, the cheapest
/// model that may answer (ADR 0036). Every other name leaves the configured
/// provider in charge, because ADR 0013 makes the hub's configuration the
/// destination and a client's key never a selector. When `options` names a UI
/// directory, the listener also serves the built user interface and falls back
/// to `index.html` for a client route.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the address does not parse, a remote
/// address has no TLS, the TLS files do not load, or the UI directory does not
/// exist, and [`AerieError::Storage`] when the listener cannot bind.
pub async fn serve(
    store: &Store,
    address: &str,
    config: Option<Config>,
    tls: Option<crate::tls::Config>,
    options: Options,
) -> Result<()> {
    let parsed: SocketAddr = address
        .parse()
        .map_err(|e| AerieError::Config(format!("bad listen address: {e}")))?;
    require_tls_for_remote(parsed, tls.is_some())?;
    let listener = TcpListener::bind(parsed)
        .await
        .map_err(|e| AerieError::Storage(format!("bind {address}: {e}")))?;
    serve_bound(store, listener, config, tls, options).await
}

/// Serves on a listener the caller bound.
///
/// A caller that has to know the address **before** the server starts cannot bind, release, and hope
/// nothing takes the port: that window is real, and under a load of parallel tests it is taken. This
/// entry point exists so such a caller keeps its own listener and hands it over instead. The address
/// the listener is bound to is what is logged and what it serves on.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the listener's address cannot be read or the TLS
/// configuration cannot be loaded.
pub async fn serve_bound(
    store: &Store,
    listener: TcpListener,
    config: Option<Config>,
    tls: Option<crate::tls::Config>,
    options: Options,
) -> Result<()> {
    let local = listener
        .local_addr()
        .map_err(|e| AerieError::Storage(format!("listen address: {e}")))?;
    require_tls_for_remote(local, tls.is_some())?;
    let tls = match tls {
        Some(config) => {
            // rustls has no default provider until one is installed. The agent
            // listener installs it too, and a second install is not an error.
            let _ = rustls::crypto::ring::default_provider().install_default();
            Some(Arc::new(crate::tls::load(&config)?))
        }
        None => None,
    };
    let options = Arc::new(canonical_options(options).await?);
    tracing::info!(
        address = %local,
        tls = tls.is_some(),
        ui = options.ui_dir.is_some(),
        "OpenAI-compatible API listener started"
    );
    // The provider path has no pool of its own, so the listener installs the
    // audit pool once here.
    crate::provider::set_audit_pool(store.pool().clone());
    // A saved remote provider can be a row written before discovery filtered task models or before
    // prices were stored. Refreshing beside the listener repairs it without delaying startup, and
    // a failure is logged by the refresh itself.
    if let Some(data_dir) = options.data_dir.clone() {
        let pool = store.pool().clone();
        tokio::spawn(async move {
            crate::provider_config::refresh_remote(&pool, &data_dir).await;
        });
    }
    let mut hub = Hub::new(
        store.pool().clone(),
        config,
        options.requests_per_minute,
        options.data_dir.clone(),
    );
    // The agent listener in this process owns the sessions, and the window's machine read asks
    // whether the machine it names holds one. A listener started without an agent listener has
    // none, and then the read reports nothing as connected rather than guessing from a row.
    hub.sessions = options.sessions.clone();
    serve_listener(listener, Arc::new(hub), tls, options).await
}

/// Resolves the UI directory to an absolute path with no symbolic link.
///
/// Every file request resolves against this path, so the prefix check compares
/// two canonical paths.
async fn canonical_options(mut options: Options) -> Result<Options> {
    let Some(dir) = options.ui_dir.take() else {
        return Ok(options);
    };
    let root = tokio::fs::canonicalize(&dir).await.map_err(|e| {
        AerieError::Config(format!(
            "cannot use the UI directory {}: {e}",
            dir.display()
        ))
    })?;
    options.ui_dir = Some(root);
    Ok(options)
}

/// Refuses a plaintext listener on a non-loopback address.
///
/// A plaintext API key crosses every hop between the client and the hub, so a
/// remote bind must terminate TLS. The hub TLS configuration also asks for a
/// client certificate, which keeps the endpoint closed to an unknown caller.
fn require_tls_for_remote(address: SocketAddr, tls: bool) -> Result<()> {
    if address.ip().is_loopback() || tls {
        return Ok(());
    }
    Err(AerieError::Config(format!(
        "refusing to bind {address} without TLS; use loopback or give a certificate"
    )))
}

/// Accepts connections until the listener fails.
async fn serve_listener<A: Api + 'static>(
    listener: TcpListener,
    state: Arc<A>,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
    options: Arc<Options>,
) -> Result<()> {
    let local = listener
        .local_addr()
        .map_err(|e| AerieError::Storage(format!("listen address: {e}")))?;
    let acceptor = tls.map(TlsAcceptor::from);
    loop {
        let (stream, peer) = listener
            .accept()
            .await
            .map_err(|e| AerieError::Storage(format!("accept: {e}")))?;
        let state = Arc::clone(&state);
        let acceptor = acceptor.clone();
        let options = Arc::clone(&options);
        tokio::spawn(async move {
            match acceptor {
                Some(acceptor) => match acceptor.accept(stream).await {
                    Ok(stream) => exchange(stream, state, options, peer, local).await,
                    Err(error) => tracing::warn!(%peer, %error, "the TLS handshake failed"),
                },
                None => exchange(stream, state, options, peer, local).await,
            }
        });
    }
}

/// Reads one request, writes one response, and closes the connection.
async fn exchange<A: Api, S>(
    mut stream: S,
    state: Arc<A>,
    options: Arc<Options>,
    peer: SocketAddr,
    local: SocketAddr,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut response = match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(raw)) => match desktop_target(&raw) {
            Some(session_id) => {
                desktop(stream, &raw, &session_id, &*state, &options, peer).await;
                return;
            }
            None => handle(&*state, &raw, &options, peer, local).await,
        },
        Ok(Err(response)) => response,
        Err(_) => error_response(
            ApiErrorCode::InvalidRequest,
            "the request was not complete in time",
        ),
    };
    if let Err(error) = write_response(&mut stream, &mut response).await {
        tracing::warn!(%error, "cannot write the API response");
    }
}

/// Reads one request until its head and its declared body are complete.
async fn read_request<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> std::result::Result<Vec<u8>, Response> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(_) => {
                return Err(error_response(
                    ApiErrorCode::InvalidRequest,
                    "the connection failed before the request was complete",
                ));
            }
        }
        if let Some(end) = head_end(&buffer) {
            let length = content_length(&buffer[..end]).unwrap_or(0);
            if length > MAX_BODY_BYTES {
                return Err(too_large_response());
            }
            if buffer.len() >= end + length {
                break;
            }
        } else if buffer.len() > MAX_HEAD_BYTES {
            return Err(error_response(
                ApiErrorCode::InvalidRequest,
                "the request head is too large",
            ));
        }
        if buffer.len() > MAX_BODY_BYTES + MAX_HEAD_BYTES {
            return Err(too_large_response());
        }
    }
    Ok(buffer)
}

/// Returns the index just past the header terminator.
fn head_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

/// Returns the declared content length.
fn content_length(head: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(head).ok()?;
    text.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}

/// How a path is authenticated, so no route falls back to trusting the peer address (ADR 0069).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RouteClass {
    /// No credential: health, the first-run status and setup token, and the static UI.
    Public,
    /// A bearer API key, with the `--allow-origin` CORS allow-list.
    ApiKey,
    /// The route's own signature, token or setup token: hooks, pings, peers, and broadcast.
    Signed,
    /// The window that started this hub: loopback, its per-launch secret, Host and Origin.
    Window,
}

/// The broadcast process's own read-only and rotation routes.
///
/// They are under `/window/` but are not the window and hold no owner authority: their own token
/// (in the body for verify and claim, or [`BROADCAST_TOKEN_HEADER`] for the scene) authenticates
/// them, so revocation and rotation still apply (ADR 0069).
fn is_broadcast_path(path: &str) -> bool {
    path == SCENE_PATH
        || path == crate::management::CLAIM_PATH
        || path == crate::management::VERIFY_PATH
}

/// Whether a path is one of the window's own routes.
///
/// This is the one list the gate uses. Every loopback check in the handler modules is covered by
/// this predicate, and the test `every_window_route_is_classified` keeps the constants in step.
fn is_window_path(path: &str) -> bool {
    if is_broadcast_path(path) {
        return false;
    }
    path.starts_with("/window/")
        || path == RENAME_PATH
        || path == crate::provider_config::PATH
        || path.starts_with("/providers/")
        || path == crate::privileges::PATH
        || path.starts_with("/privileges/")
        || path == crate::packs::PATH
        || path == crate::model_choice::PATH
        || path == PROJECT_FIT_PATH
        || path == crate::collaboration::PATH
        || path == crate::collaboration::PEER_PATH
        || path == crate::connectors::PATH
        || path == crate::handoffs::PATH
        || is_workspace_path(path)
        || path == crate::workspace::BOTS
        || path.starts_with("/bots/")
}

/// Classifies a path for the gate in [`handle`].
///
/// Anything that is not an explicit public, API-key, signed or window route is treated as a window
/// route when it is not a static UI read, so a new route cannot silently inherit the old loopback
/// trust.
fn route_class(method: &str, path: &str, ui_dir: bool) -> RouteClass {
    if path == HEALTH_PATH || path == crate::setup::PATH {
        return RouteClass::Public;
    }
    if is_broadcast_path(path)
        || path == FEDERATION_PATH
        || path == PEER_PROVIDER_PATH
        || path.starts_with(crate::hooks::PATH_PREFIX)
        || path.starts_with(crate::hooks::PING_PREFIX)
    {
        return RouteClass::Signed;
    }
    if path == "/v1" || path.starts_with("/v1/") || path.starts_with("/admin/") {
        return RouteClass::ApiKey;
    }
    if is_window_path(path) {
        return RouteClass::Window;
    }
    // Only the static UI served from `--ui-dir` is an unclassified public read; every other route
    // -- including an unknown GET -- is a window route until it is explicitly classified.
    if method == "GET" && ui_dir {
        RouteClass::Public
    } else {
        RouteClass::Window
    }
}

/// Returns one header's value, refusing duplicate headers with that name.
fn single_header_value<'a>(headers: &[&'a str], name: &str) -> Option<&'a str> {
    let mut found = None;
    for line in headers {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            if found.is_some() {
                return None;
            }
            found = Some(value.trim());
        }
    }
    found
}

/// Compares two secrets without an early return on the first differing byte.
fn secrets_match(presented: &str, expected: &str) -> bool {
    let presented = presented.as_bytes();
    let expected = expected.as_bytes();
    if presented.len() != expected.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in presented.iter().zip(expected) {
        difference |= left ^ right;
    }
    difference == 0
}

/// True when the request is a state-changing method.
fn is_state_changing(method: &str) -> bool {
    !matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// True when the request carries the window's per-launch secret on loopback.
fn loopback_owner(headers: &[&str], options: &Options, peer: SocketAddr) -> bool {
    if !peer.ip().is_loopback() {
        return false;
    }
    let Some(expected) = options
        .owner_secret
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    let Some(presented) = single_header_value(headers, OWNER_SECRET_HEADER) else {
        return false;
    };
    secrets_match(presented, expected)
}

/// True when the Host header names the loopback authority this listener is bound to.
///
/// A wildcard-bound listener (`0.0.0.0` or `::`) is also reachable on this machine through a
/// loopback host with its port, so a local broadcast process connecting that way is accepted.
fn host_is_bound_loopback_authority(headers: &[&str], local: SocketAddr) -> bool {
    let Some(host) = single_header_value(headers, "host") else {
        return false;
    };
    let host = host.trim();
    if host.eq_ignore_ascii_case(&local.to_string()) {
        return true;
    }
    if !local.ip().is_loopback() && !local.ip().is_unspecified() {
        return false;
    }
    let port = local.port();
    host.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
        || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
        || host.eq_ignore_ascii_case(&format!("[::1]:{port}"))
}

/// True when the Origin header is the window's own loopback origin or an allowed origin.
fn window_origin_allowed(origin: &str, local: SocketAddr, allow_origins: &[String]) -> bool {
    if origin.contains(['\r', '\n']) {
        return false;
    }
    if origin.eq_ignore_ascii_case(&format!("http://{local}")) {
        return true;
    }
    if local.ip().is_loopback()
        && origin.eq_ignore_ascii_case(&format!("http://localhost:{}", local.port()))
    {
        return true;
    }
    allow_origins.iter().any(|candidate| candidate == origin)
}

/// True when the request declares a JSON content type.
fn is_json_content_type(headers: &[&str]) -> bool {
    header_value(headers, "content-type").is_some_and(|value| {
        value
            .split(';')
            .next()
            .map(str::trim)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("application/json"))
    })
}

/// Applies the default-deny gate before any route runs.
///
/// A window route needs loopback and the per-launch secret; a request that presents the secret must
/// also name the bound loopback Host, an allowed window or UI Origin, and a JSON content type when
/// it changes state.
fn gate_request(
    method: &str,
    path: &str,
    headers: &[&str],
    options: &Options,
    peer: SocketAddr,
    local: SocketAddr,
) -> Option<Response> {
    let local_owner = loopback_owner(headers, options, peer);
    if route_class(method, path, options.ui_dir.is_some()) == RouteClass::Window && !local_owner {
        return Some(error_response(
            ApiErrorCode::PolicyDenied,
            "this route is reachable only by the window that started this hub",
        ));
    }
    if is_broadcast_path(path) {
        if !host_is_bound_loopback_authority(headers, local) {
            return Some(error_response(
                ApiErrorCode::PolicyDenied,
                "the request host is not this hub",
            ));
        }
        if let Some(origin) = header_value(headers, "origin")
            && !window_origin_allowed(origin, local, &options.allow_origins)
        {
            return Some(error_response(
                ApiErrorCode::PolicyDenied,
                "the request origin is not the window or an allowed origin",
            ));
        }
    }
    if !local_owner {
        return None;
    }
    if !host_is_bound_loopback_authority(headers, local) {
        return Some(error_response(
            ApiErrorCode::PolicyDenied,
            "the request host is not this hub",
        ));
    }
    match header_value(headers, "origin") {
        Some(origin) if !window_origin_allowed(origin, local, &options.allow_origins) => {
            return Some(error_response(
                ApiErrorCode::PolicyDenied,
                "the request origin is not the window or an allowed origin",
            ));
        }
        None if is_state_changing(method) => {
            return Some(error_response(
                ApiErrorCode::PolicyDenied,
                "a state-changing window request needs an origin",
            ));
        }
        _ => {}
    }
    if is_state_changing(method) && !is_json_content_type(headers) {
        return Some(error_response(
            ApiErrorCode::InvalidRequest,
            "a state-changing window request needs a JSON content type",
        ));
    }
    None
}

/// Handles one complete request.
async fn handle<A: Api>(
    state: &A,
    raw: &[u8],
    options: &Options,
    peer: SocketAddr,
    local: SocketAddr,
) -> Response {
    let Some(end) = head_end(raw) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the request has no header terminator",
        );
    };
    let Ok(head) = std::str::from_utf8(&raw[..end]) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the request head is not UTF-8",
        );
    };
    let mut lines = head.lines().map(|line| line.trim_end_matches('\r'));
    let Some(line) = lines.next() else {
        return error_response(ApiErrorCode::InvalidRequest, "the request is empty");
    };
    let Some((method, target)) = request_line(line) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the request line is not valid",
        );
    };
    let path = target.split('?').next().unwrap_or(target);
    let headers: Vec<&str> = lines.collect();
    if let Some(response) = gate_request(method, path, &headers, options, peer, local) {
        return response;
    }
    let origin =
        allowed_origin(header_value(&headers, "origin"), &options.allow_origins).map(str::to_owned);
    let request = Incoming {
        method,
        path,
        target,
        headers: &headers,
        raw,
        end,
        options,
        peer,
        origin,
    };
    if let Some(response) = setup_route(state, &request).await {
        return response;
    }
    if let Some(response) = window_route(state, &request).await {
        return response;
    }
    if let Some(response) = openai_route(state, &request).await {
        return response;
    }
    if path.starts_with("/v1/") {
        return error_response(ApiErrorCode::NotFound, "no such path");
    }
    if method != "GET" {
        return method_not_allowed("use GET for the user interface");
    }
    serve_static(path, options).await
}

/// One parsed request, so the route groups take one argument instead of nine.
struct Incoming<'a> {
    method: &'a str,
    path: &'a str,
    target: &'a str,
    headers: &'a [&'a str],
    raw: &'a [u8],
    end: usize,
    options: &'a Options,
    peer: SocketAddr,
    origin: Option<String>,
}

/// Serves one forwarded model call from a paired peer, under a peer grant token.
///
/// ADR 0050. The bearer value is the token the paying hub minted when it allowed the request; the
/// token names one grant, and the grant names one provider, a model list, purposes, and caps. The
/// provider's credential never leaves this hub, and a refusal carries a sentence but never the
/// provider's body. The call is charged before the reply is returned, so a cap cannot be passed by
/// a call whose reply the peer already has.
async fn peer_provider<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    match forwarded_call(state, request).await {
        Ok(response) => response,
        Err((code, message)) => error_response(code, &message),
    }
}

/// One model call a peer forwarded.
#[derive(Debug, serde::Deserialize)]
struct ForwardedCall {
    /// The model it asks for.
    model: String,
    /// The conversation.
    messages: Vec<aerie_llm::ChatMessage>,
}

/// The body of a forwarded call, or the refusal it earned.
fn forwarded_body(
    raw: &[u8],
    end: usize,
) -> std::result::Result<ForwardedCall, (ApiErrorCode, String)> {
    let call = serde_json::from_slice::<ForwardedCall>(raw.get(end..).unwrap_or_default())
        .map_err(|_| {
            (
                ApiErrorCode::InvalidRequest,
                "the body is not a model call: it needs a model and messages".to_owned(),
            )
        })?;
    if call.model.trim().is_empty() || call.messages.is_empty() {
        return Err((
            ApiErrorCode::InvalidRequest,
            "a forwarded call names a model and at least one message".to_owned(),
        ));
    }
    Ok(call)
}

/// Refuses a call the grant does not admit.
fn admit_forwarded(
    grant: &aerie_store::peer_grants::Grant,
    model: &str,
) -> std::result::Result<(), (ApiErrorCode, String)> {
    if !grant.models.iter().any(|allowed| allowed == model) {
        return Err((
            ApiErrorCode::PolicyDenied,
            format!("this grant does not allow {model:?}"),
        ));
    }
    if !grant.purposes.is_empty()
        && !grant
            .purposes
            .iter()
            .any(|purpose| purpose == aerie_store::grants::Purpose::General.as_str())
    {
        return Err((
            ApiErrorCode::PolicyDenied,
            "this grant does not allow an ordinary call".to_owned(),
        ));
    }
    Ok(())
}

/// Where one forwarded call goes: the client config, and the pool key that makes it when the
/// provider has a pool.
struct ForwardedTarget {
    config: aerie_llm::Config,
    key_id: Option<String>,
    call_id: Option<String>,
}

/// Builds the destination for a forwarded call, reserving a pool key when the provider has one.
///
/// The credential value exists in plaintext only for the length of this call, and a failure is this
/// hub's, not the peer's, so the sentence does not say which part could not be read. A provider with
/// key rows uses a healthy one under the same caps as a local call; only a provider with no pool
/// falls back to its own credential.
async fn forwarded_target(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    grant: &aerie_store::peer_grants::Grant,
    model: &str,
) -> std::result::Result<ForwardedTarget, (ApiErrorCode, String)> {
    let provider = aerie_store::providers::by_id(pool, &grant.provider_id)
        .await
        .ok()
        .filter(|provider| provider.enabled)
        .ok_or((
            ApiErrorCode::PolicyDenied,
            "the provider this grant names is unavailable".to_owned(),
        ))?;
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let keys = aerie_store::provider_keys::list(pool, &provider.id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "a provider's key pool could not be read");
            (
                ApiErrorCode::Internal,
                "the provider's keys could not be read".to_owned(),
            )
        })?;
    let (sealed, key_id, call_id) = if keys.is_empty() {
        let sealed = aerie_store::providers::sealed_credential_of(pool, &provider.id)
            .await
            .map_err(|error| {
                tracing::error!(%error, "a provider credential could not be read");
                (
                    ApiErrorCode::Internal,
                    "the provider credential could not be opened".to_owned(),
                )
            })?;
        (sealed, None, None)
    } else {
        let reserved = aerie_store::provider_keys::reserve(
            pool,
            &provider.id,
            &day,
            aerie_core::now_unix(),
            &[],
        )
        .await
        .map_err(|error| {
            tracing::error!(%error, "a provider key could not be reserved");
            (
                ApiErrorCode::Internal,
                "the provider's keys could not be read".to_owned(),
            )
        })?
        .ok_or((
            ApiErrorCode::PolicyDenied,
            "every key on the granted provider is quarantined, at its rate, or over its cap"
                .to_owned(),
        ))?;
        let sealed = aerie_store::provider_keys::sealed_credential(pool, &reserved.key.id)
            .await
            .map_err(|error| {
                tracing::error!(%error, "a provider key could not be read");
                (
                    ApiErrorCode::Internal,
                    "the provider credential could not be opened".to_owned(),
                )
            })?;
        (Some(sealed), Some(reserved.key.id), Some(reserved.call_id))
    };
    let key = open_forwarded_credential(pool, data_dir, sealed.as_deref()).await?;
    let headers = crate::secrets::open_headers(pool, data_dir, &provider.id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "provider headers could not be read");
            (
                ApiErrorCode::Internal,
                "the provider headers could not be read".to_owned(),
            )
        })?;
    let reasoning_effort = crate::reasoning::resolve(pool, &provider.id, model, None, false)
        .await
        .map_err(|error| {
            tracing::error!(%error, "a forwarded reasoning level could not be resolved");
            (
                ApiErrorCode::Internal,
                "the forwarded reasoning level could not be resolved".to_owned(),
            )
        })?;
    let config = aerie_llm::Config {
        base_url: provider.base_url,
        api_key: aerie_llm::SecretKey::new(key),
        model: model.to_owned(),
        reasoning_effort,
        reasoning_dialect: crate::provider_config::client_dialect(provider.reasoning),
        tools: Vec::new(),
        headers,
    };
    config
        .validate()
        .map_err(|error| (ApiErrorCode::PolicyDenied, error.message().to_owned()))?;
    Ok(ForwardedTarget {
        config,
        key_id,
        call_id,
    })
}

/// Opens a forwarded call's credential, or the empty one a loopback provider needs.
async fn open_forwarded_credential(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    sealed: Option<&str>,
) -> std::result::Result<String, (ApiErrorCode, String)> {
    let Some(sealed) = sealed else {
        return Ok(String::new());
    };
    let sealer = crate::secrets::sealer_for(pool, data_dir)
        .await
        .map_err(|error| {
            tracing::error!(%error, "the master key could not be read");
            (
                ApiErrorCode::Internal,
                "the provider credential could not be opened".to_owned(),
            )
        })?;
    sealer
        .open(sealed)
        .map(|secret| secret.expose().to_owned())
        .map_err(|error| {
            tracing::error!(%error, "a peer grant's provider credential could not be opened");
            (
                ApiErrorCode::Internal,
                "the provider credential could not be opened".to_owned(),
            )
        })
}

/// Records what a forwarded call spent on the pool key that made it.
///
/// A failed write is a warning: the reply is not lost because the ledger is busy, and the peer grant
/// is charged separately.
async fn record_forwarded_spend(
    pool: &AnyPool,
    key_id: Option<&str>,
    call_id: Option<&str>,
    provider_id: &str,
    model: &str,
    usage: aerie_llm::TokenUsage,
) {
    let Some(key_id) = key_id else {
        return;
    };
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
    let cost = aerie_store::prices::cost_micros(pool, provider_id, model, input, output)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    if let Err(error) = aerie_store::provider_keys::record(
        pool,
        key_id,
        call_id,
        &aerie_store::provider_keys::Spend {
            provider_id,
            model,
            day: &day,
            input_tokens: input,
            output_tokens: output,
            cost_micros: cost,
        },
    )
    .await
    {
        tracing::warn!(%error, "cannot record a forwarded call's key usage");
    }
}

/// The work behind [`peer_provider`], with every refusal as a value.
async fn forwarded_call<A: Api>(
    state: &A,
    request: &Incoming<'_>,
) -> std::result::Result<Response, (ApiErrorCode, String)> {
    let pool = state.pool().ok_or((
        ApiErrorCode::NotFound,
        "this hub has no providers".to_owned(),
    ))?;
    let data_dir = request.options.data_dir.as_deref().ok_or((
        ApiErrorCode::NotFound,
        "this hub has no data directory, so it cannot open a credential".to_owned(),
    ))?;
    let token = bearer_token(request.headers).ok_or((
        ApiErrorCode::PolicyDenied,
        "a forwarded call presents the grant token it was given".to_owned(),
    ))?;
    let grant = aerie_store::peer_grants::verify(pool, &token)
        .await
        .map_err(|error| {
            tracing::error!(%error, "a peer grant could not be read");
            (
                ApiErrorCode::Internal,
                "the grant could not be read".to_owned(),
            )
        })?
        .ok_or((
            ApiErrorCode::PolicyDenied,
            "this grant token is unknown, expired, or revoked".to_owned(),
        ))?;
    let call = forwarded_body(request.raw, request.end)?;
    let model = call.model.trim().to_owned();
    admit_forwarded(&grant, &model)?;
    let target = forwarded_target(pool, data_dir, &grant, &model).await?;
    let key_id = target.key_id.clone();
    let call_id = target.call_id.clone();
    let broker = crate::broker::Broker::new();
    let context = crate::provider::Context {
        broker: &broker,
        key: crate::broker::InstanceKey::new("peer", "provider"),
        pace: crate::broker::Pace::default(),
        gate: None,
        config: target.config,
    };
    let (reply, usage) = match crate::provider::call_with_usage(&context, &call.messages).await {
        Ok(answer) => answer,
        Err(error) => {
            // The provider's body is not passed on; the peer learns that the call failed. A refused
            // key is this hub's problem, so it is quarantined rather than handed the next peer call.
            tracing::warn!(%error, "a forwarded provider call failed");
            if crate::route::key_refused(&error)
                && let Some(key_id) = &key_id
            {
                let mut skip = Vec::new();
                crate::route::retire_key(pool, key_id, error.message(), &mut skip).await;
            }
            return Err((
                ApiErrorCode::Internal,
                "the provider call failed".to_owned(),
            ));
        }
    };
    record_forwarded_spend(
        pool,
        key_id.as_deref(),
        call_id.as_deref(),
        &grant.provider_id,
        &model,
        usage,
    )
    .await;
    let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
    let tokens = input.saturating_add(output);
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let cost = aerie_store::prices::cost_micros(pool, &grant.provider_id, &model, input, output)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    aerie_store::peer_grants::charge(pool, &grant.id, &day, tokens, cost)
        .await
        .map_err(|error| (ApiErrorCode::PolicyDenied, error.message().to_owned()))?;
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(&grant.grantor_user_id),
        None,
        "peer.provider.call",
        &serde_json::json!({
            "grant": grant.id,
            "peer": grant.peer_hub_id,
            "fingerprint": grant.peer_fingerprint,
            "member": grant.peer_member,
            "model": model,
            "tokens": tokens,
            "cost_micros": cost,
        }),
    )
    .await
    {
        tracing::warn!(%error, "a forwarded call could not be audited");
    }
    Ok(json_response(
        200,
        &serde_json::json!({
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": reply },
                "finish_reason": "stop",
            }],
            "usage": {
                "prompt_tokens": usage.input_tokens,
                "completion_tokens": usage.output_tokens,
            },
            "aerie": { "grant": grant.id },
        }),
    ))
}

/// The setup, provider, pack, and policy routes.
async fn setup_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path == PEER_PROVIDER_PATH {
        if request.method != "POST" {
            return Some(method_not_allowed("use POST for a forwarded call"));
        }
        return Some(peer_provider(state, request).await);
    }
    if request.path == FEDERATION_PATH {
        if request.method != "POST" {
            return Some(method_not_allowed("use POST for a peer message"));
        }
        return Some(
            federation_message(
                state.pool(),
                request.options.data_dir.as_deref(),
                request.raw,
                request.end,
            )
            .await,
        );
    }
    if request.path == crate::setup::PATH {
        return Some(
            setup(
                state,
                request.method,
                request.headers,
                request.raw,
                request.end,
                request.options,
            )
            .await,
        );
    }
    if request.path == RENAME_PATH {
        if request.method != "POST" {
            return Some(method_not_allowed("use POST to rename the installation"));
        }
        return Some(rename(state, request.raw, request.end, request.peer).await);
    }
    if request.path == crate::collaboration::PEER_PATH {
        return Some(peer_requests_route(state, request).await);
    }
    if request.path == crate::collaboration::PATH {
        return Some(collaboration_route(state, request).await);
    }
    if request.path == crate::management::PATH {
        return Some(management_route(state, request).await);
    }
    if request.path == crate::limits::PATH {
        return Some(limits_route(state, request).await);
    }
    provider_setup_route(state, request).await
}

/// Answers the access-request route: what was asked, and the six answers.
///
/// Loopback only, like the window's other surfaces. A request names two accounts and nobody else
/// may read it; the answer carries no credential, and a provider allowance is a bounded grant.
async fn peer_requests_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let answer = crate::collaboration::peer_answer(
        pool,
        request.method,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
        request.options.data_dir.as_deref(),
    )
    .await;
    json_response(answer.status, &answer.body)
}

async fn connector_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let answer = crate::connectors::answer(
        pool,
        request.method,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

async fn handoff_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let answer = crate::handoffs::answer(
        pool,
        request.method,
        request.target,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

async fn deferred_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let answer = crate::deferred_panel::answer(
        pool,
        request.options.data_dir.as_deref(),
        request.method,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

async fn board_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let body = request.raw.get(request.end..).unwrap_or_default();
    let answer = if request.path == crate::reviews::PATH {
        crate::reviews::answer(pool, request.method, body, request.peer).await
    } else {
        crate::memory_panel::answer(
            pool,
            request.method,
            request.target,
            request.raw,
            request.end,
            request.peer,
        )
        .await
    };
    json_response(answer.status, &answer.body)
}

async fn collaboration_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no owner");
    };
    let answer = crate::collaboration::answer(
        pool,
        request.method,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
        request.options.data_dir.as_deref(),
    )
    .await;
    json_response(answer.status, &answer.body)
}

/// The provider, model, pack, and policy routes.
async fn provider_setup_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path == crate::provider_config::PATH {
        return Some(
            providers_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.options,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::provider_config::MODELS_PATH {
        return Some(
            provider_models_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.options,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::provider_config::ROLES_PATH {
        return Some(
            provider_roles_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::provider_config::REQUIREMENT_PATH {
        return Some(
            provider_requirement_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::provider_grants::PATH {
        return Some(
            provider_grants_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::provider_config::KEYS_PATH {
        return Some(
            provider_keys_route(
                state,
                request.method,
                request.target,
                request.raw,
                request.end,
                request.options,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::model_choice::PATH {
        return Some(
            model_choice_route(
                state,
                request.method,
                request.target,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == PROJECT_FIT_PATH {
        return Some(
            project_fit_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::privileges::PATH || request.path == crate::privileges::REVOKE_PATH {
        return Some(
            privileges_route(
                state,
                request.method,
                request.path,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::packs::PATH {
        return Some(
            packs_route(
                state,
                request.method,
                request.raw,
                request.end,
                request.peer,
            )
            .await,
        );
    }
    None
}

/// The manager switches, which need a store before they can answer.
async fn management_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(
            ApiErrorCode::NotFound,
            "this hub has no management switches",
        );
    };
    let answer = crate::management::answer(
        pool,
        request.method,
        request.headers,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

async fn limits_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no budgets to read");
    };
    let answer = crate::limits::answer(
        pool,
        request.method,
        request.headers,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

/// The window, workspace, conversation, admin, and hook routes.
async fn window_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if is_workspace_path(request.path) {
        return Some(
            workspace_route(
                state,
                request.method,
                request.path,
                request.target,
                request.raw,
                request.end,
                request.options,
                request.peer,
            )
            .await,
        );
    }
    if request.path == crate::connectors::PATH {
        return Some(connector_route(state, request).await);
    }
    if request.path == crate::handoffs::PATH {
        return Some(handoff_route(state, request).await);
    }
    if request.path == crate::deferred_panel::PATH {
        return Some(deferred_route(state, request).await);
    }
    if request.path == crate::memory_panel::PATH || request.path == crate::reviews::PATH {
        return Some(board_route(state, request).await);
    }
    if request.path == crate::conversations::PATH
        || request.path.starts_with(crate::conversations::ITEM_PREFIX)
    {
        return Some(conversations_route(state, request).await);
    }
    window_control_route(state, request).await
}

/// The window control, admin, hook, and health routes.
async fn window_control_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if let Some(response) = cancel_route(state, request).await {
        return Some(response);
    }
    if let Some(response) = claim_route(request) {
        return Some(response);
    }
    if let Some(response) = verify_route(state, request).await {
        return Some(response);
    }
    if let Some(response) = scene_route(state, request).await {
        return Some(response);
    }
    if let Some(response) = window_read_route(state, request).await {
        return Some(response);
    }
    if request.path.starts_with("/admin/") {
        return Some(admin_route(state, request).await);
    }
    hook_route(state, request).await
}

/// Answers `POST /window/cancel`.
async fn cancel_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path != CANCEL_PATH {
        return None;
    }
    if request.method != "POST" {
        return Some(method_not_allowed("use POST to stop a turn"));
    }
    Some(cancel_turn(state, request.raw, request.end, request.peer).await)
}

/// Answers the broadcast process's rotation claim.
fn claim_route(request: &Incoming<'_>) -> Option<Response> {
    if request.path != crate::management::CLAIM_PATH {
        return None;
    }
    if request.method != "POST" {
        return Some(method_not_allowed(
            "use POST to claim a rotated broadcast token",
        ));
    }
    let answer = crate::management::claim(
        request.peer,
        request.raw.get(request.end..).unwrap_or_default(),
    );
    Some(json_response(answer.status, &answer.body))
}

/// Answers the broadcast process's token verification.
async fn verify_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path != crate::management::VERIFY_PATH {
        return None;
    }
    if request.method != "POST" {
        return Some(method_not_allowed("use POST to check a broadcast token"));
    }
    let Some(pool) = state.pool() else {
        return Some(error_response(
            ApiErrorCode::NotFound,
            "this hub has no management settings",
        ));
    };
    let answer = crate::management::verify(
        pool,
        request.peer,
        request.raw.get(request.end..).unwrap_or_default(),
    )
    .await;
    Some(json_response(answer.status, &answer.body))
}

/// Answers the read-only scene for the broadcast token or the window secret.
async fn scene_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path != SCENE_PATH {
        return None;
    }
    if request.method != "GET" {
        return Some(method_not_allowed("use GET for the broadcast scene"));
    }
    Some(window_scene_route(state, request.headers, request.peer, request.options).await)
}

/// Answers one `/window/<surface>` read.
async fn window_read_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    let name = request.path.strip_prefix(WINDOW_PATH_PREFIX)?;
    if request.method != "GET" {
        return Some(method_not_allowed("the window's view is read only"));
    }
    Some(window_view(state, name, request.target, request.peer).await)
}

/// The hook and health routes.
async fn hook_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if let Some(name) = request.path.strip_prefix(crate::hooks::PING_PREFIX) {
        if request.method != "POST" {
            return Some(method_not_allowed("use POST for a ping"));
        }
        return Some(
            ping(
                state,
                name,
                request.headers,
                request.raw,
                request.end,
                request.options,
                request.peer,
            )
            .await,
        );
    }
    if let Some(name) = request.path.strip_prefix(crate::hooks::PATH_PREFIX) {
        if request.method != "POST" {
            return Some(method_not_allowed("use POST for a hook"));
        }
        return Some(
            hook(
                state,
                name,
                request.headers,
                request.raw,
                request.end,
                request.options,
            )
            .await,
        );
    }
    if request.path == HEALTH_PATH {
        if request.method != "GET" {
            return Some(method_not_allowed("use GET for the health check"));
        }
        return Some(json_response(200, &json!({"status": "ok"})));
    }
    None
}

/// The admin surface, whose only write is adding a provider with a setup token.
async fn admin_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    // One write, and it is not the surface changing its mind: adding a provider needs a setup
    // token issued at the hub's own terminal, so the browser is still not trusted with the
    // decision on its own (ADR 0021).
    let write = request.path == crate::admin_api::PROVIDERS && request.method == "POST";
    if !write && request.method != "GET" {
        return method_not_allowed("the admin surface is read only; use the command line");
    }
    admin(
        state,
        request.method,
        request.path,
        request.headers,
        request.raw,
        request.end,
        request.options,
        request.peer,
    )
    .await
}

/// The stored conversations, which are the one write on the window prefix.
async fn conversations_route<A: Api>(state: &A, request: &Incoming<'_>) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no conversation store");
    };
    let answer = crate::conversations::answer(
        pool,
        request.method,
        request.target,
        request.raw.get(request.end..).unwrap_or_default(),
        request.peer,
    )
    .await;
    json_response(answer.status, &answer.body)
}

/// The OpenAI-compatible and secret routes, each carrying the caller's CORS origin.
async fn openai_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path == QUEUE_PATH || request.path.starts_with(QUEUE_ITEM_PREFIX) {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = queue(
            state,
            request.method,
            request.target,
            request.headers,
            request.raw,
            request.end,
            request.peer,
            request.options,
        )
        .await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    if request.path == CHAT_PATH {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = chat(
            state,
            request.method,
            request.headers,
            request.raw,
            request.end,
            request.peer,
            request.options,
        )
        .await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    if request.path == EMBEDDINGS_PATH {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = embeddings(
            state,
            request.method,
            request.headers,
            request.raw,
            request.end,
            request.peer,
        )
        .await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    secret_route(state, request).await
}

/// The secret, approval, and model routes.
async fn secret_route<A: Api>(state: &A, request: &Incoming<'_>) -> Option<Response> {
    if request.path == SECRET_REQUEST_PATH {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = secret_request(
            state,
            request.headers,
            request.raw,
            request.end,
            request.peer,
        )
        .await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    if let Some(id) = request.path.strip_prefix(SECRET_LEASE_PATH_PREFIX) {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = secret_state(state, id, request.headers, request.peer).await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    if let Some(id) = request.path.strip_prefix(APPROVAL_PATH_PREFIX) {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = approval(state, id, request.headers, request.peer).await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    if request.path == MODELS_PATH || request.path.starts_with(MODEL_PATH_PREFIX) {
        if request.method == "OPTIONS" {
            return Some(preflight(request.origin.as_deref()));
        }
        let response = models(
            state,
            request.method,
            request.path,
            request.headers,
            request.peer,
        )
        .await;
        return Some(with_origin(response, request.origin.as_deref()));
    }
    None
}

/// Adds the caller's origin to a response that a browser is allowed to read.
fn with_origin(mut response: Response, origin: Option<&str>) -> Response {
    if let Some(origin) = origin {
        response
            .headers
            .push(("Access-Control-Allow-Origin", origin.to_owned()));
    }
    response
}

/// Whether a path belongs to the window's workspace module.
fn is_workspace_path(path: &str) -> bool {
    [
        crate::workspace::BOTS,
        crate::workspace::BOT_PERMISSIONS,
        crate::workspace::COMPUTER,
        crate::workspace::APPEARANCE,
        crate::workspace::BOT_WORKSPACE,
        crate::workspace::BOT_NETWORK,
        crate::workspace::SCHEDULES,
        crate::workspace::MESSAGES,
        crate::workspace::MESSAGES_READ,
        crate::workspace::RECENT_MESSAGES,
        crate::workspace::MESSAGE_THREADS,
        crate::workspace::MESSAGE_THREAD,
        crate::workspace::GROUPS,
        crate::workspace::VAULT,
        crate::workspace::TEAMS,
        crate::workspace::NETWORK,
        crate::workspace::UI_PREFERENCES,
        crate::profile::PATH,
        crate::routine::PATH,
        crate::board::PATH,
        crate::squad::PATH,
        crate::lab::PATH,
        crate::shared_workspace::PATH,
    ]
    .contains(&path)
}

/// Returns the desktop session identifier when the request targets the desktop route.
///
/// The listener needs this before it parses the request in full, because the
/// route takes the connection over for a WebSocket and stops writing HTTP
/// replies after the upgrade.
fn desktop_target(raw: &[u8]) -> Option<String> {
    let end = head_end(raw)?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let line = head.lines().next()?.trim_end_matches('\r');
    let (_, target) = request_line(line)?;
    let path = target.split('?').next().unwrap_or(target);
    path.strip_prefix(DESKTOP_PATH_PREFIX).map(str::to_owned)
}

/// Wraps a stream so that bytes already read are delivered before new ones.
///
/// The listener reads a request head before it knows that the request is a
/// WebSocket upgrade. The WebSocket handshake has to see that head again, and
/// the first frames may already sit in the same read. The head is replayed on
/// its own so that the handshake sees no trailing bytes, and any frames that
/// followed it are replayed after the handshake.
struct Prefixed<S> {
    /// The request head, which the handshake reads.
    head: std::io::Cursor<Vec<u8>>,
    /// The bytes that followed the head, which the WebSocket reads.
    rest: std::io::Cursor<Vec<u8>>,
    /// The stream that follows the buffered bytes.
    inner: S,
}

impl<S> Prefixed<S> {
    /// Wraps `inner`, with `raw` delivered first.
    fn new(raw: Vec<u8>, inner: S) -> Self {
        let split = head_end(&raw).unwrap_or(raw.len());
        let rest = raw[split..].to_vec();
        let mut head = raw;
        head.truncate(split);
        Self {
            head: std::io::Cursor::new(head),
            rest: std::io::Cursor::new(rest),
            inner,
        }
    }
}

/// Copies from a cursor into `buffer`, and returns false when it is empty.
fn read_cursor(cursor: &mut std::io::Cursor<Vec<u8>>, buffer: &mut ReadBuf<'_>) -> bool {
    let position = usize::try_from(cursor.position()).unwrap_or(usize::MAX);
    let remaining = cursor.get_ref().get(position..).unwrap_or_default();
    if remaining.is_empty() {
        return false;
    }
    let count = remaining.len().min(buffer.remaining());
    buffer.put_slice(&remaining[..count]);
    cursor.set_position((position + count) as u64);
    true
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if read_cursor(&mut this.head, buffer) || read_cursor(&mut this.rest, buffer) {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(context, buffer)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(context)
    }
}

/// Builds the refusal for a ticket that does not open the named session.
fn ticket_refused() -> Response {
    error_response(ApiErrorCode::PolicyDenied, DESKTOP_TICKET_REFUSED)
}

/// Serves one desktop stream on the API listener.
///
/// The ticket is the only credential on this route. Only an admin API key may
/// create a ticket, and the command line enforces that; a ticket is issued for
/// one account and one session, so presenting it authenticates that account for
/// this stream and no API key is read here.
///
/// Authentication runs in this order:
///
/// 1. The `Origin` header must be present and must match an entry of
///    `--allow-origin`. A WebSocket upgrade is not covered by the same-origin
///    policy, so a request that does not say where it came from is refused
///    rather than assumed to be a browser.
/// 2. The ticket must arrive either as the one `aerie.desktop.<ticket>` entry
///    of `Sec-WebSocket-Protocol` (which a browser can set) or in
///    `X-Desktop-Ticket` (which a non-browser client sets), and
///    [`aerie_store::desktop::consume_ticket`] must accept it for this session.
///    Any refusal is `403` with the same text, so the caller learns nothing
///    about which check failed.
///
/// The ticket is never read from a query string: a URL lands in logs, history,
/// and `Referer`.
///
/// After the upgrade the route relays frames only. The response selects the bare
/// `aerie.desktop` subprotocol, and the browser receives the agent's RFB bytes as
/// a binary stream. Every frame the browser sends becomes one `desktop.input`.
/// Whether a view-only session may send input is decided by the agent, so this
/// route does not inspect the frames and does not duplicate that refusal.
///
/// The agent session is closed in every path after it opens, including a relay
/// failure, so a browser that goes away cannot leave a desktop running.
///
/// A refusal before the upgrade is written by this function. After the upgrade it
/// owns the connection and writes nothing else.
async fn desktop<A: Api, S>(
    mut stream: S,
    raw: &[u8],
    session_id: &str,
    state: &A,
    options: &Options,
    peer: SocketAddr,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let session = match desktop_admit(state, options, raw, session_id).await {
        Ok(session) => session,
        Err(mut response) => {
            if let Err(error) = write_response(&mut stream, &mut response).await {
                tracing::warn!(%error, "cannot write the desktop refusal");
            }
            return;
        }
    };
    let Some(pool) = state.pool() else {
        // The admission check already refused a hub with no store, so this is
        // unreachable; closing the stream is the safe answer if it happens.
        return;
    };
    desktop_relay(stream, raw, pool, session, session_id, options, peer).await;
}

/// Returns the ticket that a `Sec-WebSocket-Protocol` header offers.
///
/// The header holds a comma-separated list. Exactly one entry may start with
/// [`DESKTOP_SUBPROTOCOL_PREFIX`]; its remainder is the ticket. A second such
/// entry is a refusal, because choosing one would hide an ambiguity.
///
/// # Errors
///
/// Returns `Err(())` when more than one entry names a ticket, or when one names
/// an empty ticket.
fn subprotocol_ticket<'a>(headers: &[&'a str]) -> std::result::Result<Option<&'a str>, ()> {
    let mut found = None;
    for line in headers {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("sec-websocket-protocol") {
            continue;
        }
        for entry in value.split(',') {
            let Some(ticket) = entry.trim().strip_prefix(DESKTOP_SUBPROTOCOL_PREFIX) else {
                continue;
            };
            if ticket.is_empty() || found.is_some() {
                return Err(());
            }
            found = Some(ticket);
        }
    }
    Ok(found)
}

/// Selects the desktop subprotocol on the upgrade reply.
///
/// The page offered `aerie.desktop.<ticket>`, and a browser accepts the
/// connection only when the reply names one of the offered protocols. This
/// writes the bare [`DESKTOP_SUBPROTOCOL`], never the ticket.
/// The upgrade callback signature is fixed by the library, so the size of its
/// error type is not ours to choose.
#[allow(clippy::result_large_err)]
fn desktop_subprotocol(
    _request: &tokio_tungstenite::tungstenite::handshake::server::Request,
    mut response: tokio_tungstenite::tungstenite::handshake::server::Response,
) -> std::result::Result<
    tokio_tungstenite::tungstenite::handshake::server::Response,
    tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
> {
    response.headers_mut().insert(
        tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL,
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static(DESKTOP_SUBPROTOCOL),
    );
    Ok(response)
}

/// Returns true when the request asks for a WebSocket upgrade.
///
/// The check runs after the ticket, so a malformed upgrade still spends one
/// ticket. It exists to refuse a plain request before the connection is handed
/// to the WebSocket layer, which would otherwise close without an HTTP reply.
fn websocket_upgrade(headers: &[&str]) -> bool {
    header_value(headers, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && header_value(headers, "connection").is_some_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        })
        && header_value(headers, "sec-websocket-version") == Some("13")
        && header_value(headers, "sec-websocket-key").is_some_and(|value| !value.is_empty())
}

/// Checks the origin and the ticket for one desktop stream.
///
/// # Errors
///
/// Returns the refusal that the listener writes. Every ticket refusal has the
/// same text, and each check reads one ticket only after the origin passed.
async fn desktop_admit<A: Api>(
    state: &A,
    options: &Options,
    raw: &[u8],
    session_id: &str,
) -> std::result::Result<aerie_store::desktop::Session, Response> {
    let Some(end) = head_end(raw) else {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the request has no header terminator",
        ));
    };
    let Ok(head) = std::str::from_utf8(&raw[..end]) else {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the request head is not UTF-8",
        ));
    };
    let mut lines = head.lines().map(|line| line.trim_end_matches('\r'));
    let Some(line) = lines.next() else {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the request is empty",
        ));
    };
    let Some((method, target)) = request_line(line) else {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the request line is not valid",
        ));
    };
    if method != "GET" {
        return Err(method_not_allowed("use GET for a desktop stream"));
    }
    let path = target.split('?').next().unwrap_or(target);
    let Some(named) = path.strip_prefix(DESKTOP_PATH_PREFIX) else {
        return Err(error_response(ApiErrorCode::NotFound, "no such path"));
    };
    if named.is_empty() || named.contains('/') {
        return Err(error_response(
            ApiErrorCode::NotFound,
            "no such desktop session",
        ));
    }
    let headers: Vec<&str> = lines.collect();

    // The origin comes first. A missing origin and an unlisted origin are both
    // refusals, and neither consumes the ticket.
    let Some(origin) = header_value(&headers, "origin") else {
        return Err(error_response(
            ApiErrorCode::PolicyDenied,
            "a desktop stream needs a browser origin",
        ));
    };
    if allowed_origin(Some(origin), &options.allow_origins).is_none() {
        return Err(error_response(
            ApiErrorCode::PolicyDenied,
            "the request origin is not allowed",
        ));
    }

    let ticket = match subprotocol_ticket(&headers) {
        Ok(Some(ticket)) => Some(ticket),
        Ok(None) => header_value(&headers, DESKTOP_TICKET_HEADER),
        Err(()) => return Err(ticket_refused()),
    };
    let Some(ticket) = ticket else {
        return Err(ticket_refused());
    };
    let Some(pool) = state.pool() else {
        return Err(error_response(
            ApiErrorCode::NotFound,
            "this hub serves no desktops",
        ));
    };
    if let Err(error) = aerie_store::desktop::consume_ticket(pool, ticket, session_id).await {
        return match error {
            AerieError::PolicyDenied(_) => Err(ticket_refused()),
            other => {
                tracing::error!(%other, "cannot consume a desktop ticket");
                Err(error_response(
                    ApiErrorCode::Internal,
                    "the ticket check failed",
                ))
            }
        };
    }

    if !websocket_upgrade(&headers) {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the request is not a WebSocket upgrade",
        ));
    }

    match aerie_store::desktop::get(pool, session_id).await {
        Ok(Some(session)) if session.ended_at.is_none() => Ok(session),
        Ok(_) => Err(error_response(
            ApiErrorCode::NotFound,
            "no such desktop session",
        )),
        Err(error) => {
            tracing::error!(%error, "cannot read a desktop session");
            Err(error_response(
                ApiErrorCode::Internal,
                "the desktop session check failed",
            ))
        }
    }
}

/// Relays frames between one browser socket and one agent desktop.
///
/// The agent session is closed in every path after it opens, including a relay
/// failure, so a browser that goes away cannot leave a desktop running.
async fn desktop_relay<S>(
    stream: S,
    raw: &[u8],
    pool: &AnyPool,
    session: aerie_store::desktop::Session,
    session_id: &str,
    options: &Options,
    peer: SocketAddr,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // The handshake replays the bytes that the listener already read. A handshake
    // failure writes its own HTTP reply, so this path must not write another one.
    let prefixed = Prefixed::new(raw.to_vec(), stream);
    let socket = match tokio_tungstenite::accept_hdr_async(prefixed, desktop_subprotocol).await {
        Ok(socket) => socket,
        Err(error) => {
            tracing::warn!(%error, %peer, session = %session_id, "the desktop handshake failed");
            end_desktop_session(pool, session_id, "the desktop handshake failed").await;
            return;
        }
    };

    // The session lives in the process that runs `serve`. When this listener is
    // that process the stream is local, and when it is not — `aerie-hub api`
    // beside a server — the stream comes through the admin socket instead of
    // finding an empty map (plan §7.49.102). The two paths are the same relay
    // with a different reader, so the route cannot behave differently in a split
    // deployment.
    let mut desktop = match open_desktop(&session, session_id, options).await {
        Ok(desktop) => desktop,
        Err(error) => {
            tracing::warn!(%error, session = %session_id, "cannot open the desktop stream");
            end_desktop_session(pool, session_id, "the machine did not open the desktop").await;
            let mut socket = socket;
            let _ = socket.close(None).await;
            return;
        }
    };

    // The machine names what it started. A session whose machine never says so
    // is over: the viewer has a socket that will never carry a pixel, and the
    // record must not claim a desktop that may not exist.
    let (started_image, started_display) = match desktop.opened().await {
        Ok(report) => report,
        Err(reason) => {
            tracing::warn!(session = %session_id, %reason, "the desktop did not open");
            end_desktop_session(pool, session_id, &reason).await;
            let mut socket = socket;
            let _ = socket.close(None).await;
            return;
        }
    };
    if let Err(error) =
        aerie_store::desktop::adopt(pool, session_id, &started_image, &started_display).await
    {
        // The record is worth more than the stream, but a record that cannot be
        // corrected is not a reason to drop a viewer who is already connected.
        tracing::warn!(%error, session = %session_id, "cannot record what the machine started");
    }
    tracing::info!(
        session = %session_id,
        image = %started_image,
        display_id = %started_display,
        "desktop stream open"
    );

    // Why this stream ends. The first reason set is the one the record keeps.
    let mut reason = "the viewer left".to_owned();
    let (mut sink, mut source) = socket.split();
    loop {
        tokio::select! {
            message = source.next() => match message {
                Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(bytes))) => {
                    if let Err(error) = desktop.input(bytes.as_ref()).await {
                        tracing::warn!(%error, session = %session_id, "cannot send desktop input");
                        reason = format!("the viewer's input was refused: {error}");
                        break;
                    }
                }
                Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                    // A text frame is either a control frame this route knows or
                    // RFB bytes that arrived as text. The envelope is checked
                    // first, and only a frame that names no control reaches the
                    // machine as bytes.
                    match serde_json::from_str::<DesktopControlFrame>(&text) {
                        Ok(frame) => {
                            if let Some(clipboard) = frame.clipboard
                                && let Err(error) = desktop.paste(&clipboard.text).await
                            {
                                tracing::warn!(%error, session = %session_id, "cannot send a paste");
                                reason = format!("the viewer's paste was refused: {error}");
                                break;
                            }
                        }
                        Err(_) => {
                            if let Err(error) = desktop.input(text.as_bytes()).await {
                                tracing::warn!(%error, session = %session_id, "cannot send desktop input");
                                reason = format!("the viewer's input was refused: {error}");
                                break;
                            }
                        }
                    }
                }
                Some(Ok(tokio_tungstenite::tungstenite::Message::Ping(data))) => {
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Pong(data))
                        .await
                        .is_err()
                    {
                        reason = "the viewer went away".to_owned();
                        break;
                    }
                }
                Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    tracing::warn!(%error, session = %session_id, "the browser connection failed");
                    reason = format!("the viewer's connection failed: {error}");
                    break;
                }
            },
            event = desktop.recv() => match event {
                Some(DesktopFrame::Frame(bytes)) => {
                    let frame = tokio_tungstenite::tungstenite::Bytes::from(bytes);
                    if sink
                        .send(tokio_tungstenite::tungstenite::Message::Binary(frame))
                        .await
                        .is_err()
                    {
                        reason = "the viewer went away".to_owned();
                        break;
                    }
                }
                Some(DesktopFrame::Ended { message }) => {
                    // The machine's own reason is the one an operator reads.
                    if let Some(message) = message {
                        reason = message;
                    }
                    break;
                }
                None => break,
                // A second open, input from the agent, and clipboard rows are
                // not part of this route. The clipboard path is a side channel
                // of its own.
                Some(_) => {}
            },
        }
    }
    let _ = sink.close().await;
    if let Err(error) = desktop.close().await {
        tracing::warn!(%error, session = %session_id, "cannot close the desktop session");
    }
    end_desktop_session(pool, session_id, &reason).await;
}

/// Ends one desktop session and writes the audit row for it, exactly once.
///
/// Two paths can end a stream — the viewer leaving and the machine reporting its
/// own end — so the write belongs to the one that actually ends the row.
/// [`aerie_store::desktop::finish`] reports that difference, and the audit row is
/// written only when it is true. The row carries what an operator asks later:
/// who watched, on which machine, whether they could type, when it ran, and why
/// it ended. It carries no keystroke, because that would be a worse artifact
/// than the one it means to control.
async fn end_desktop_session(pool: &AnyPool, session_id: &str, reason: &str) {
    let ended = match aerie_store::desktop::finish(pool, session_id, reason).await {
        Ok(ended) => ended,
        Err(error) => {
            tracing::warn!(%error, session = %session_id, "cannot end the desktop session");
            return;
        }
    };
    let Some(ended) = ended else {
        // Another path ended it first and wrote the row.
        return;
    };
    let detail = json!({
        "session": ended.id,
        "machine": ended.machine_id,
        "viewer": ended.viewer,
        "input": ended.input,
        "image": ended.image,
        "display": ended.display,
        "started_at": ended.started_at,
        "ended_at": ended.ended_at,
        "reason": ended.ended_reason,
    });
    if let Err(error) = aerie_store::append_audit(
        pool,
        None,
        Some(&ended.machine_id),
        "desktop.closed",
        &detail,
    )
    .await
    {
        tracing::warn!(%error, session = %session_id, "cannot write the desktop audit row");
    }
}

/// A control frame that the browser sends on a desktop stream instead of RFB bytes.
///
/// The stream is one socket and the RFB bytes are opaque, so a text frame is the
/// only place a control message can live: a binary frame is always input for the
/// machine. The envelope names itself, so an unexpected text frame is a refusal
/// and never a guess.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct DesktopControlFrame {
    /// The clipboard transfer, when this frame carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clipboard: Option<ClipboardFrame>,
}

/// One clipboard transfer as the browser writes it.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ClipboardFrame {
    /// The text. It is a paste, so the direction is always `in`.
    text: String,
}

/// One frame of a desktop stream, from either side of a process boundary.
#[derive(Debug)]
enum DesktopFrame {
    /// Image bytes for the browser.
    Frame(Vec<u8>),
    /// The machine named the image it started and the display it claimed.
    Opened {
        /// The container image.
        image: String,
        /// The display, as `:N`.
        display: String,
    },
    /// The stream ended, with the machine's own reason when it gave one.
    Ended {
        /// The reason the machine gave, when it gave one.
        message: Option<String>,
    },
    /// An event that this route does not carry.
    Other,
}

/// One open desktop stream, local or relayed.
enum Desktop {
    /// The agent session is in this process.
    Local {
        /// The machine that owns the session.
        machine: String,
        /// The session identifier.
        session_id: String,
        /// The stream from the agent.
        stream: crate::transport::DesktopStream,
    },
    /// The agent session is in the process that runs `serve`.
    Relayed(crate::admin::DesktopConnection),
}

impl Desktop {
    /// Reads the next frame.
    async fn recv(&mut self) -> Option<DesktopFrame> {
        match self {
            Self::Local { stream, .. } => match stream.events.recv().await {
                Some(crate::transport::DesktopEvent::Frame(bytes)) => {
                    Some(DesktopFrame::Frame(bytes))
                }
                Some(crate::transport::DesktopEvent::Opened { image, display }) => {
                    Some(DesktopFrame::Opened { image, display })
                }
                Some(crate::transport::DesktopEvent::Ended { message, .. }) => {
                    Some(DesktopFrame::Ended { message })
                }
                None => Some(DesktopFrame::Ended { message: None }),
                Some(_) => Some(DesktopFrame::Other),
            },
            Self::Relayed(stream) => match stream.events.recv().await {
                Some(crate::admin::DesktopEvent::Frame { data_hex }) => {
                    match aerie_core::hash::hex_decode(&data_hex) {
                        Ok(bytes) => Some(DesktopFrame::Frame(bytes)),
                        Err(error) => {
                            tracing::warn!(%error, "a relayed desktop frame is not hex");
                            Some(DesktopFrame::Other)
                        }
                    }
                }
                Some(crate::admin::DesktopEvent::Opened { image, display }) => {
                    Some(DesktopFrame::Opened { image, display })
                }
                Some(crate::admin::DesktopEvent::Closed { message, .. }) => {
                    Some(DesktopFrame::Ended { message })
                }
                Some(crate::admin::DesktopEvent::Error { message })
                | Some(crate::admin::DesktopEvent::Rejected { message, .. }) => {
                    Some(DesktopFrame::Ended {
                        message: Some(message),
                    })
                }
                None => Some(DesktopFrame::Ended { message: None }),
            },
        }
    }

    /// Waits for the machine to say what it started.
    ///
    /// The session row is written before the machine is asked, so at this point
    /// it holds the caller's guess. The machine's report is the fact that the
    /// record keeps: it names the image that is running and the display it
    /// claimed, and neither is knowable to the hub.
    ///
    /// The wait has a deadline because the machine may never answer — it may
    /// have gone away between the ticket and the request — and a browser that
    /// waits for ever is a stream that nothing ends.
    ///
    /// # Errors
    ///
    /// Returns the reason the stream did not open: the machine's own message,
    /// or the fact that it did not answer inside [`DESKTOP_OPEN_TIMEOUT`].
    async fn opened(&mut self) -> std::result::Result<(String, String), String> {
        let wait = async {
            loop {
                match self.recv().await {
                    Some(DesktopFrame::Opened { image, display }) => {
                        return Ok((image, display));
                    }
                    Some(DesktopFrame::Ended { message }) => {
                        return Err(message.unwrap_or_else(|| {
                            "the machine ended the desktop before it opened".to_owned()
                        }));
                    }
                    Some(_) => continue,
                    None => {
                        return Err("the machine ended the desktop before it opened".to_owned());
                    }
                }
            }
        };
        match tokio::time::timeout(DESKTOP_OPEN_TIMEOUT, wait).await {
            Ok(result) => result,
            Err(_) => Err(format!(
                "the machine did not answer within {} seconds",
                DESKTOP_OPEN_TIMEOUT.as_secs()
            )),
        }
    }

    /// Sends bytes to the machine.
    ///
    /// A view-only session is refused by the agent, so this does not inspect the
    /// bytes and does not duplicate that decision.
    async fn input(&self, bytes: &[u8]) -> aerie_core::Result<()> {
        match self {
            Self::Local {
                machine,
                session_id,
                ..
            } => crate::transport::desktop_input(machine, session_id, bytes).await,
            Self::Relayed(stream) => {
                let control = crate::admin::DesktopControl::Input {
                    data_hex: aerie_core::hash::hex_encode(bytes),
                };
                stream.control.send(control).map_err(|_| {
                    aerie_core::AerieError::NotFound("the desktop relay has ended".to_owned())
                })
            }
        }
    }

    /// Sends one paste to the machine.
    ///
    /// A view-only session refuses it in the agent, which is where the decision
    /// belongs: the paste is `ClientCutText`, which the agent classifies as input.
    async fn paste(&self, text: &str) -> aerie_core::Result<()> {
        match self {
            Self::Local {
                machine,
                session_id,
                ..
            } => crate::transport::desktop_clipboard(machine, session_id, "in", text).await,
            Self::Relayed(stream) => {
                // The relay carries a paste the same way it carries pixels: the
                // frame is one the control stream already understands.
                stream
                    .control
                    .send(crate::admin::DesktopControl::Paste {
                        text: text.to_owned(),
                    })
                    .map_err(|_| {
                        aerie_core::AerieError::NotFound("the desktop relay has ended".to_owned())
                    })
            }
        }
    }

    /// Ends the stream.
    async fn close(&self) -> aerie_core::Result<()> {
        match self {
            Self::Local {
                machine,
                session_id,
                ..
            } => crate::transport::desktop_close(machine, session_id).await,
            Self::Relayed(stream) => stream
                .control
                .send(crate::admin::DesktopControl::Close)
                .map_err(|_| {
                    aerie_core::AerieError::NotFound("the desktop relay has ended".to_owned())
                }),
        }
    }
}

/// Opens the stream in this process, or through the admin socket.
///
/// The local attempt is the normal one. It fails with `NotFound` when the
/// machine has no session in this process, which is the split deployment; the
/// relay is tried only then, and only when a listener is there to take it.
async fn open_desktop(
    session: &aerie_store::desktop::Session,
    session_id: &str,
    options: &Options,
) -> aerie_core::Result<Desktop> {
    let open = || DesktopOpen {
        session_id: session_id.to_owned(),
        image: session.image.clone(),
        display: session.display.clone(),
        input: session.input,
        cols: 0,
        rows: 0,
    };
    match crate::transport::desktop_open(&session.machine_id, open()).await {
        Ok(stream) => Ok(Desktop::Local {
            machine: session.machine_id.clone(),
            session_id: session_id.to_owned(),
            stream,
        }),
        Err(local) => {
            let Some(data_dir) = options.data_dir.as_deref() else {
                return Err(local);
            };
            if !crate::admin::is_listening(data_dir) {
                return Err(local);
            }
            let request = crate::admin::Request::DesktopOpen {
                machine: session.machine_id.clone(),
                session_id: session_id.to_owned(),
                image: session.image.clone(),
                display: session.display.clone(),
                input: session.input,
            };
            match crate::admin::desktop_session(data_dir, &request).await {
                Ok(connection) => Ok(Desktop::Relayed(connection)),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "the desktop relay failed, and the local stream was not there either"
                    );
                    Err(local)
                }
            }
        }
    }
}

/// Handles one chat request after the CORS decision.
///
/// The row for a valid key is written after the work, because it holds the
/// status that the listener returns. The row never holds the token, the body,
/// or the prompt.
/// The prefix of the window's own read-only view of the hub.
///
/// The window draws the surfaces a browser draws, so it reads the same answers the admin surface
/// builds — but it is not an administrator: it has no key and no session. What makes it safe is
/// that the whole prefix is a read, that it refuses any method but `GET`, and that it answers only
/// a loopback peer (ADR 0032). A write, an approval, and a secret all stay on their own routes,
/// where the authority is a person's.
pub const WINDOW_PATH_PREFIX: &str = "/window/";

/// The one window write: the stop control while a turn is in flight.
///
/// It grants nothing and reaches no decision. It names a run, or the current one, and sets that
/// turn's cooperative stop signal. The peer must be loopback and the hub must have an owner, so a
/// machine with no owner yet cannot be told to stop work by a stranger. It is deliberately under
/// the `/window/` prefix but matched before the read-only view, whose `GET` rule it does not obey.
pub const CANCEL_PATH: &str = "/window/cancel";

/// The route that changes what the installation calls itself.
///
/// The name is drawn in a title and a navigation bar and nothing else: it grants no permission and
/// reaches no decision. It is still not open to the network, because the one hub that has no owner
/// yet has no session to check and an unowned installation should not be rechristened from another
/// machine. The peer must be loopback, which is where the window that runs this hub already is.
pub const RENAME_PATH: &str = "/rename";

async fn cancel_turn<A: Api>(state: &A, raw: &[u8], end: usize, peer: SocketAddr) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "only the window on this machine can stop a turn",
        );
    }
    // The owner is the authority here, not a key and not a bot token. A hub with no owner has no
    // person the stop could be attributed to, and its answer is the same refusal the window's reads
    // give. This route is not reachable as a tool: it is not in the catalogue and needs no key.
    match state.caller_for_loopback().await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                ApiErrorCode::PolicyDenied,
                "only the owner at this machine can stop a turn",
            );
        }
        Err(error) => {
            tracing::error!(%error, "cannot read the owner for a stop request");
            return error_response(
                ApiErrorCode::PolicyDenied,
                "the owner could not be read, so the turn was not stopped",
            );
        }
    }
    let run_id = match stop_target(raw.get(end..).unwrap_or_default()) {
        Ok(run_id) => run_id,
        Err(message) => return error_response(ApiErrorCode::InvalidRequest, message),
    };
    let Some(cancels) = state.cancels() else {
        return error_response(
            ApiErrorCode::NotFound,
            "this hub is not running a turn it can stop",
        );
    };
    match cancels.cancel(run_id.as_deref()) {
        Some(stopped) => json_response(200, &json!({ "cancelled": true, "run_id": stopped })),
        None => error_response(
            ApiErrorCode::NotFound,
            match run_id {
                Some(id) => format!("{id} is not a turn that is running"),
                None => "no turn is running".to_owned(),
            },
        ),
    }
}

/// Reads the optional run id from a stop request.
///
/// An empty body, or an empty `run_id`, means "the current turn": the window's normal call. A body
/// that is not a JSON object with a string `run_id` is a mistake worth naming rather than a stop
/// that silently lands on the wrong run.
fn stop_target(body: &[u8]) -> std::result::Result<Option<String>, &'static str> {
    if body.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(None);
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "the stop request is not JSON")?;
    match value.get("run_id") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(id)) if id.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(id)) => Ok(Some(id.trim().to_owned())),
        Some(_) => Err("run_id has to be a string"),
    }
}

/// Answers the window's read-only view of one surface.
///
/// The name is one of the admin reads — `status`, `teams`, `secrets`, `machines`, `desktops`,
/// `jobs`, `audit`, `captures` — and the answer is the one the admin surface builds, so the two
/// cannot disagree. `machine` is the exception: it is this computer's machine with the live session
/// counted, which the admin surface cannot answer because it has no sessions. `trace` is the live
/// run-event feed, which is process state rather than a store read; `?since=<id>` asks for the
/// events after the last one the window drew. Nothing here writes: the admin surface's one write is
/// not reachable through this prefix, and a `GET` is the only method the caller accepts. The one
/// write under `/window/` is [`CANCEL_PATH`], and it is matched before this read-only prefix.
async fn window_view<A: Api>(state: &A, name: &str, target: &str, peer: SocketAddr) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the window reads the hub from the machine it runs on",
        );
    }
    // The run-history read is the one two-segment window surface. It is matched before the segment
    // rule below so `/window/trace` keeps its own single-segment behavior and every other slash
    // path stays refused.
    if name == "trace/runs" {
        return window_trace_runs(state, target).await;
    }
    // A name is one segment. A path with a slash is not a surface, and letting it through would let
    // the prefix reach a route it was not meant to name.
    if name.is_empty() || name.contains('/') {
        return error_response(ApiErrorCode::NotFound, "no such window surface");
    }
    if name == "trace" {
        return window_trace(state, target).await;
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no window surface");
    };
    if name == "usage" || name == "overview" || name == "runs" {
        return window_usage(pool, name, target).await;
    }
    if name == "team" {
        return window_team(pool, target).await;
    }
    if name == "subtasks" {
        return window_subtasks(pool, target).await;
    }
    if name == "machine" {
        return window_machine(pool, state).await;
    }
    if name == "checklist" {
        return window_checklist(pool, state).await;
    }
    if name == "team-audit" {
        return window_team_audit(pool, target).await;
    }
    window_admin(pool, name, state).await
}

/// The team's audit export: only team and project records, with their chain fields.
///
/// The filter is the store's, not the caller's: a team name in the query is the only thing this
/// route accepts, and a private row is not in the answer however the export is asked for.
async fn window_team_audit(pool: &sqlx::AnyPool, target: &str) -> Response {
    let query = query_of(target);
    let Some(team) = query_value(query, "team").filter(|team| !team.trim().is_empty()) else {
        return error_response(ApiErrorCode::InvalidRequest, "the export names a team");
    };
    let limit = query_value(query, "limit")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(5_000)
        .clamp(1, 100_000);
    match aerie_store::audit::export_for_team(pool, team.trim(), limit).await {
        Ok((name, rows)) => json_response(
            200,
            &serde_json::json!({
                "team": name,
                "rows": rows,
                "exported_at": aerie_core::now_unix(),
            }),
        ),
        Err(AerieError::NotFound(what)) => error_response(ApiErrorCode::NotFound, &what),
        Err(AerieError::Invalid(message)) => error_response(ApiErrorCode::InvalidRequest, &message),
        Err(error) => {
            tracing::error!(%error, "the team audit export failed");
            error_response(ApiErrorCode::Internal, "the export failed")
        }
    }
}

/// The refusal a message kind earns before any handler runs, or `None`.
fn peer_refusal(kind: &str) -> Option<Response> {
    if let Some(reason) = crate::federation::not_implied(kind) {
        return Some(json_response(
            200,
            &json!({ "refused": format!("{kind} is not shared with a paired installation: {reason}") }),
        ));
    }
    if let Some(reason) = crate::federation::not_delegated(kind) {
        return Some(json_response(
            200,
            &json!({
                "refused": format!(
                    "{kind} is not an operation a paired installation may ask for: {reason}"
                ),
            }),
        ));
    }
    None
}

/// A peer operation's answer: a refusal is an HTTP 200 with the reason inside, because the message
/// was authentic and the answer is "no".
fn peer_outcome(result: aerie_core::Result<serde_json::Value>) -> Response {
    match result {
        Ok(answer) => json_response(200, &answer),
        Err(error) => json_response(200, &json!({ "refused": error.message() })),
    }
}

/// Stores the token an `access.decision` carried, or revokes the one a denial ends.
///
/// The token is the one credential in this message, so it is sealed before the row exists and the
/// plaintext exists only for the length of the call. A decision that is not "allowed" revokes any
/// token for the grant it names, because the paying hub has just said the allowance is gone.
async fn accept_access_decision(
    pool: &sqlx::AnyPool,
    data_dir: Option<&std::path::Path>,
    fingerprint: &str,
    body: &str,
) -> aerie_core::Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct Decision {
        #[serde(default)]
        request: String,
        decision: String,
        #[serde(default)]
        token: String,
        #[serde(default)]
        grant: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        models: Vec<String>,
        #[serde(default)]
        expires_at: Option<i64>,
    }
    let decision = serde_json::from_str::<Decision>(body)
        .map_err(|_| AerieError::Invalid("the body is not an access decision".to_owned()))?;
    let peer = aerie_store::federation::peer_by_fingerprint(pool, fingerprint).await?;
    if decision.decision.starts_with("allow") {
        if decision.token.is_empty() || decision.provider.trim().is_empty() {
            return Err(AerieError::Invalid(
                "an allowed decision carries a token and the provider it opens".to_owned(),
            ));
        }
        let Some(data_dir) = data_dir else {
            return Err(AerieError::Config(
                "this hub has no master key, so it cannot seal the token".to_owned(),
            ));
        };
        let sealer = crate::secrets::sealer_for(pool, data_dir).await?;
        let sealed = sealer.seal(&decision.token)?;
        let expires_at = decision
            .expires_at
            .unwrap_or_else(|| aerie_core::now_unix() + 86_400);
        aerie_store::peer_tokens::store(
            pool,
            &aerie_store::peer_tokens::NewToken {
                peer_hub_id: &peer.id,
                peer_fingerprint: fingerprint,
                grant_id: &decision.grant,
                provider: decision.provider.trim(),
                models: &decision.models,
                purposes: &[],
                sealed: &sealed,
                expires_at,
            },
        )
        .await?;
        let _ = aerie_store::append_audit(
            pool,
            None,
            None,
            "collaboration.peer_token",
            &serde_json::json!({
                "peer": peer.id,
                "fingerprint": fingerprint,
                "grant": decision.grant,
                "provider": decision.provider.trim(),
                "models": decision.models,
                "expires_at": expires_at,
            }),
        )
        .await;
    } else if !decision.grant.is_empty() {
        let _ = aerie_store::peer_tokens::revoke_grant(pool, &decision.grant).await;
    }
    Ok(serde_json::json!({
        "ok": true,
        "request": decision.request,
        "decision": decision.decision,
    }))
}

/// Stores one access request a peer sent, for the owner here to answer.
///
/// The peer is resolved from the fingerprint the signature verified, so the request cannot name
/// another installation. The owner is the target: a federated request is made to the person who
/// owns the provider, and this hub's owner is the only account a peer can ask. The request carries
/// no credential and no response body, and the answer travels back as `access.decision`.
async fn accept_access_request(
    pool: &sqlx::AnyPool,
    fingerprint: &str,
    body: &str,
) -> aerie_core::Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        request: Request,
    }
    #[derive(serde::Deserialize)]
    struct Request {
        id: String,
        member: String,
        kind: String,
        #[serde(default)]
        scope_type: String,
        #[serde(default)]
        scope_id: String,
        summary: String,
        reason: String,
        #[serde(default)]
        task: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        models: Vec<String>,
        #[serde(default)]
        purposes: Vec<String>,
        #[serde(default)]
        expires_in: Option<i64>,
    }
    let Envelope { request } = serde_json::from_str::<Envelope>(body).map_err(|_| {
        AerieError::Invalid("the body is not an access request with its fields".to_owned())
    })?;
    let peer = aerie_store::federation::peer_by_fingerprint(pool, fingerprint).await?;
    if peer.revoked {
        return Err(AerieError::PolicyDenied(
            "this peer is revoked, so it may not ask for anything".to_owned(),
        ));
    }
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    let Some(kind) = aerie_store::collaboration::Kind::parse(&request.kind) else {
        return Err(AerieError::Invalid(
            "a request kind is provider, machine, project, or resource".to_owned(),
        ));
    };
    let purposes: Option<Vec<aerie_store::grants::Purpose>> = request
        .purposes
        .iter()
        .map(|purpose| aerie_store::grants::Purpose::parse(purpose.trim()))
        .collect();
    let purposes = purposes.ok_or_else(|| {
        AerieError::Invalid(
            "a purpose is verification, cheap-subtask, summarization, or general".to_owned(),
        )
    })?;
    let expires_in = request
        .expires_in
        .unwrap_or(aerie_store::collaboration::REQUEST_TTL_SECS)
        .clamp(60, 7 * 86_400);
    let provider =
        (kind == aerie_store::collaboration::Kind::Provider).then_some(request.provider.as_str());
    let id = aerie_store::peer_requests::receive(
        pool,
        &aerie_store::peer_requests::Received {
            peer_hub_id: &peer.id,
            peer_fingerprint: fingerprint,
            peer_member: &request.member,
            peer_request_id: &request.id,
            target: &owner.user_id.to_string(),
            kind,
            scope_type: &request.scope_type,
            scope_id: &request.scope_id,
            summary: &request.summary,
            reason: &request.reason,
            task: &request.task,
            provider,
            models: &request.models,
            purposes: &purposes,
            expires_at: aerie_core::now_unix() + expires_in,
        },
    )
    .await?;
    let _ = aerie_store::append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        None,
        "collaboration.peer_requested",
        &serde_json::json!({
            "request": id,
            "peer": peer.id,
            "fingerprint": fingerprint,
            "member": request.member,
            "kind": request.kind,
            "provider": request.provider,
        }),
    )
    .await;
    let _ = aerie_store::desktop_notifications::push(
        pool,
        &aerie_store::desktop_notifications::New {
            event: "collaboration.requested",
            severity: "info",
            summary: &format!(
                "{} on a paired hub asks for {}: {}",
                request.member, request.kind, request.summary
            ),
            ts: aerie_core::now_unix(),
            link: None,
            rule: None,
        },
    )
    .await;
    Ok(serde_json::json!({ "request": id, "state": "open" }))
}

/// Answers the read-only scene: bots, and recent traffic without bodies.
///
/// This route is the explicit exception to the `/window/` prefix (ADR 0069). It is loopback only
/// and accepts either the window secret (`x-aerie-owner-secret`, for the desktop's optional GL
/// orbit child, which inherits it in its environment) or the broadcast process's own token
/// (`x-aerie-broadcast-token`, checked against the stored token on every call so revoking or
/// rotating it takes effect at once). A window-secret request gets the same Host and Origin gate
/// as any window request; a broadcast-token request gets the loopback Host check and no owner
/// authority.
async fn window_scene_route<A: Api>(
    state: &A,
    headers: &[&str],
    peer: SocketAddr,
    options: &Options,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the broadcast scene is read by the process on the machine the hub runs on",
        );
    }
    if !loopback_owner(headers, options, peer) {
        let Some(token) = single_header_value(headers, BROADCAST_TOKEN_HEADER) else {
            return error_response(ApiErrorCode::PolicyDenied, "the broadcast token is missing");
        };
        let Some(pool) = state.pool() else {
            return error_response(ApiErrorCode::NotFound, "this hub has no scene");
        };
        match aerie_store::management::verify_token(pool, token).await {
            Ok(true) => {}
            Ok(false) => {
                return error_response(
                    ApiErrorCode::PolicyDenied,
                    "the broadcast token is not valid",
                );
            }
            Err(error) => {
                tracing::error!(%error, "the broadcast token check failed");
                return error_response(ApiErrorCode::Internal, "the read failed");
            }
        }
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no scene");
    };
    window_scene(pool).await
}

async fn window_scene(pool: &sqlx::AnyPool) -> Response {
    let now = aerie_core::now_unix();
    if let Err(error) = aerie_store::bots::default_bot(pool).await {
        tracing::error!(%error, "the scene's default bot failed");
        return error_response(ApiErrorCode::Internal, "the read failed");
    }
    let bots = match aerie_store::bots::list(pool).await {
        Ok(bots) => bots,
        Err(error) => {
            tracing::error!(%error, "the scene's bots failed");
            return error_response(ApiErrorCode::Internal, "the read failed");
        }
    };
    let messages = aerie_store::mailbox::recent(pool, now.saturating_sub(60), 100)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|message| {
            serde_json::json!({
                "from": message.from,
                "to": message.to,
                "created_at": message.created_at,
            })
        })
        .collect::<Vec<_>>();
    let bots = bots
        .into_iter()
        .map(|bot| {
            serde_json::json!({
                "id": bot.id,
                "name": bot.name,
                "role": bot.role,
                "model": bot.model,
                "enabled": bot.enabled,
                "computer": bot.computer,
                "color": bot.color,
            })
        })
        .collect::<Vec<_>>();
    json_response(
        200,
        &serde_json::json!({
            "bots": bots,
            "messages": messages,
            "updated_at": now,
        }),
    )
}

/// The live run-event feed and the stored replay of one run.
///
/// `?since=<id>` is the live in-memory read. `?run=<run_id>` is a read-only replay of one run's
/// stored events, oldest first; replay reads rows (or the in-memory copy when a fake has no store)
/// and never runs a tool or asks an approval.
async fn window_trace<A: Api>(state: &A, target: &str) -> Response {
    let query = path_query(target);
    let names_run = query
        .split('&')
        .any(|pair| pair == "run" || pair.starts_with("run="));
    if names_run {
        let run = query_value(query, "run").map_or("", str::trim);
        if run.is_empty() {
            return error_response(ApiErrorCode::InvalidRequest, "run names a run id");
        }
        if let Some(trace) = state.trace() {
            trace.flush().await;
        }
        let mut events = Vec::new();
        if let Some(pool) = state.pool() {
            match aerie_store::run_events::for_run(pool, run).await {
                Ok(rows) => {
                    events = rows.into_iter().filter_map(replay_event).collect();
                }
                Err(error) => {
                    tracing::error!(%error, "the run replay read failed");
                    return error_response(ApiErrorCode::Internal, "the read failed");
                }
            }
        }
        if events.is_empty()
            && let Some(trace) = state.trace()
        {
            events = trace.for_run(run);
        }
        if events.is_empty() {
            return error_response(ApiErrorCode::NotFound, "no events for that run");
        }
        return json_response(
            200,
            &serde_json::json!({
                "events": events,
                "run_id": run,
                "truncated": false,
            }),
        );
    }
    let Some(trace) = state.trace() else {
        return error_response(ApiErrorCode::NotFound, "this hub keeps no live trace");
    };
    let since = match query_value(query, "since") {
        None => 0,
        Some(value) => match value.parse::<u64>() {
            Ok(id) => id,
            Err(_) => {
                return error_response(ApiErrorCode::InvalidRequest, "since is not an event id");
            }
        },
    };
    json_response(200, &trace.since(since))
}

/// The default number of stored runs the run-history read returns.
const RUN_HISTORY_DEFAULT: i64 = 20;

/// The most stored runs one run-history read may return.
const RUN_HISTORY_MAX: i64 = 100;

/// Lists recent persisted runs, grouped by `run_id`, newest first.
///
/// This is the durable read behind the window's run-history picker. It reads `run_events` rows only
/// and never runs a tool or asks an approval; the live feed and one-run replay keep their own
/// routes under `/window/trace`.
async fn window_trace_runs<A: Api>(state: &A, target: &str) -> Response {
    let query = path_query(target);
    let limit = match query_value(query, "limit") {
        None => RUN_HISTORY_DEFAULT,
        Some(value) => match value.parse::<i64>() {
            Ok(count) if count > 0 => count.min(RUN_HISTORY_MAX),
            _ => return error_response(ApiErrorCode::InvalidRequest, "limit is not a count"),
        },
    };
    if let Some(trace) = state.trace() {
        trace.flush().await;
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub keeps no stored runs");
    };
    match aerie_store::run_events::recent_runs(pool, limit).await {
        Ok(runs) => json_response(200, &serde_json::json!({ "runs": runs })),
        Err(error) => {
            tracing::error!(%error, "the run-history read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

fn replay_event(record: aerie_store::run_events::Record) -> Option<crate::trace::Event> {
    let kind = crate::trace::EventKind::parse(&record.kind)?;
    Some(crate::trace::Event {
        id: u64::try_from(record.event_id).unwrap_or(0),
        run_id: record.run_id,
        kind,
        ts: record.ts,
        actor: record.actor,
        tool: record.tool,
        action: record.action,
        decision: record.decision,
        risk: record.risk,
        state: record.state,
        text: record.text,
    })
}

/// The manager's usage surfaces, which are absent while the dashboard is off.
async fn window_usage(pool: &sqlx::AnyPool, name: &str, target: &str) -> Response {
    let settings = match aerie_store::management::read(pool).await {
        Ok(settings) => settings,
        Err(error) => {
            tracing::error!(%error, "the management settings failed");
            return error_response(ApiErrorCode::Internal, "the read failed");
        }
    };
    if !settings.dashboard_enabled {
        return error_response(ApiErrorCode::NotFound, "the manager dashboard is off");
    }
    let (range, from, to) = match usage_range(path_query(target)) {
        Ok(range) => range,
        Err(message) => return error_response(ApiErrorCode::InvalidRequest, message),
    };
    if name == "usage" {
        let group = query_value(path_query(target), "group").unwrap_or("agent");
        if !["agent", "model", "provider", "user", "project", "hour"].contains(&group) {
            return error_response(
                ApiErrorCode::InvalidRequest,
                "group is agent, model, provider, user, project, or hour",
            );
        }
    }
    match usage_read(pool, name, path_query(target), &range, from, to).await {
        Ok(body) => json_response(200, &body),
        Err(error) => {
            tracing::error!(%error, name, "the usage read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// The manager's Team tab: teams, members, roles, bindings, invitations, and permitted spend.
///
/// The same dashboard switch and range gate as the other management reads. The loopback window is
/// the installation's owner, so it asks as the owner; [`team_read`] takes the viewer separately so
/// the per-person spend rule is one check that a member-scoped caller can use too.
async fn window_team(pool: &sqlx::AnyPool, target: &str) -> Response {
    let settings = match aerie_store::management::read(pool).await {
        Ok(settings) => settings,
        Err(error) => {
            tracing::error!(%error, "the management settings failed");
            return error_response(ApiErrorCode::Internal, "the read failed");
        }
    };
    if !settings.dashboard_enabled {
        return error_response(ApiErrorCode::NotFound, "the manager dashboard is off");
    }
    let (range, from, to) = match usage_range(path_query(target)) {
        Ok(range) => range,
        Err(message) => return error_response(ApiErrorCode::InvalidRequest, message),
    };
    let viewer = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(_) => String::new(),
    };
    match team_read(pool, &viewer, &range, from, to).await {
        Ok(body) => json_response(200, &body),
        Err(error) => {
            tracing::error!(%error, "the team read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// Builds the Team tab answer for one viewer and range.
///
/// The range aggregate is always returned. Per-person spend is attached to each member only for a
/// team whose viewer passes [`aerie_store::teams::can_read_usage`]: the installation owner, a bound
/// `team_owner`, or an active member with a role carrying `usage.read` bound on that team. Without
/// that, the member rows carry their name and status and no spend field at all. Invitations carry
/// state, role, scope, and expiry and never the token or its hash.
async fn team_read(
    pool: &sqlx::AnyPool,
    viewer_user_id: &str,
    range: &str,
    from: i64,
    to: i64,
) -> Result<serde_json::Value> {
    let totals = aerie_store::usage_events::totals(pool, from, to).await?;
    let by_user: std::collections::BTreeMap<String, aerie_store::usage_events::Totals> =
        aerie_store::usage_events::by_user(pool, from, to)
            .await?
            .into_iter()
            .map(|group| (group.key, group.totals))
            .collect();
    let overview = aerie_store::teams::overview(pool).await?;
    let projects = aerie_store::projects::list(pool).await.unwrap_or_default();
    let mut teams = Vec::with_capacity(overview.len());
    for team in overview {
        let per_person =
            aerie_store::teams::can_read_usage(pool, &team.team.id, viewer_user_id).await?;
        let bindings = aerie_store::teams::bindings(pool, &team.team.id).await?;
        let mut members = Vec::with_capacity(team.members.len());
        for member in &team.members {
            let name = if member.display_name.trim().is_empty() {
                aerie_store::users::get_by_id(pool, &member.user_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|user| user.username)
                    .unwrap_or_else(|| member.user_id.clone())
            } else {
                member.display_name.clone()
            };
            let mut row = json!({
                "name": name,
                "status": member.status,
            });
            if per_person {
                let member_totals = by_user.get(&member.user_id).cloned().unwrap_or_default();
                row["spend"] = usage_totals_json(&member_totals);
            }
            members.push(row);
        }
        let invitations = team
            .invitations
            .iter()
            .map(|invitation| {
                json!({
                    "id": invitation.id,
                    "role": invitation.role,
                    "scope_type": invitation.scope_type,
                    "scope_id": invitation.scope_id,
                    "scope_name": scope_display_name(
                        &projects,
                        &team.team.name,
                        &invitation.scope_type,
                        &invitation.scope_id,
                    ),
                    "email": invitation.email,
                    "expires_at": invitation.expires_at,
                    "accepted": invitation.accepted,
                    "revoked": invitation.revoked,
                })
            })
            .collect::<Vec<_>>();
        let bindings = bindings
            .iter()
            .map(|binding| {
                json!({
                    "id": binding.id,
                    "member_id": binding.member_id,
                    "member": binding.member_name,
                    "role": binding.role,
                    "scope_type": binding.scope_type,
                    "scope_id": binding.scope_id,
                    "scope_name": scope_display_name(
                        &projects,
                        &team.team.name,
                        &binding.scope_type,
                        &binding.scope_id,
                    ),
                })
            })
            .collect::<Vec<_>>();
        teams.push(json!({
            "id": team.team.id,
            "name": team.team.name,
            "slug": team.team.slug,
            "per_person": per_person,
            "members": members,
            "roles": team.roles.iter().map(|role| role.name.clone()).collect::<Vec<_>>(),
            "bindings": bindings,
            "invitations": invitations,
        }));
    }
    Ok(json!({
        "range": range,
        "from": from,
        "to": to,
        "totals": usage_totals_json(&totals),
        "teams": serde_json::Value::Array(teams),
    }))
}

/// The name a binding or invitation scope is drawn with.
fn scope_display_name(
    projects: &[aerie_store::projects::Project],
    team: &str,
    scope_type: &str,
    scope_id: &str,
) -> String {
    match scope_type {
        "project" => projects
            .iter()
            .find(|project| project.id == scope_id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| scope_id.to_owned()),
        "team" => team.to_owned(),
        _ => scope_id.to_owned(),
    }
}

/// The conversation's subtask tree: typed work the turn delegated, with redacted summaries.
///
/// A subtask's input and answer never leave this route whole. Each is redacted with the same
/// redactor the hub uses before it stores a memory or a trace, then clipped to one short line: the
/// tree is for reading who did what and what it cost, not for replaying the text the child was
/// given. The tree is still a read under `/window/`, so it is loopback only and takes no key.
async fn window_subtasks(pool: &sqlx::AnyPool, target: &str) -> Response {
    let Some(conversation) = query_value(query_of(target), "conversation")
        .map(str::trim)
        .filter(|conversation| !conversation.is_empty())
    else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the subtask tree names a conversation: /window/subtasks?conversation=...",
        );
    };
    match aerie_store::subtasks::list(pool, conversation).await {
        Ok(tasks) => {
            let rows = tasks
                .iter()
                .map(|task| {
                    json!({
                        "id": task.id,
                        "parent": task.parent_subtask,
                        "depth": task.depth,
                        "machine": task.machine_id,
                        "job": task.job_id,
                        "kind": task.kind,
                        "state": task.status,
                        "input_summary": summary_text(&task.input, 160),
                        "answer_summary": summary_text(&task.output, 160),
                        "provider": task.provider,
                        "model": task.model,
                        "tokens": task.tokens,
                        "cost_micros": task.cost_micros,
                        "result": if task.status == "failed" {
                            summary_text(&task.error, 160)
                        } else {
                            String::new()
                        },
                        "created_at": task.created_at,
                        "finished_at": task.finished_at,
                    })
                })
                .collect::<Vec<_>>();
            json_response(
                200,
                &json!({
                    "conversation": conversation,
                    "subtasks": rows,
                    "updated_at": aerie_core::now_unix(),
                }),
            )
        }
        Err(error) => {
            tracing::error!(%error, "the subtask tree could not be read");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// One redacted, single-line summary. It is never the whole text it summarises.
fn summary_text(text: &str, max: usize) -> String {
    let redacted = aerie_core::Redactor::new().redact(text);
    let flattened = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut summary: String = flattened.chars().take(max).collect();
    if flattened.chars().count() > max {
        summary.push('…');
    }
    summary
}

/// This computer's machine with the live session counted.
async fn window_machine<A: Api>(pool: &sqlx::AnyPool, state: &A) -> Response {
    match crate::admin_api::local_machine(pool, state.sessions()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => {
            tracing::error!(%error, "the machine read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// The security checklist, which reads the store and the data directory.
async fn window_checklist<A: Api>(pool: &sqlx::AnyPool, state: &A) -> Response {
    match crate::checklist::snapshot(pool, state.data_dir()).await {
        Ok(body) => json_response(200, &body),
        Err(error) => {
            tracing::error!(%error, "the security checklist failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// One of the admin surface's read-only views.
async fn window_admin<A: Api>(pool: &sqlx::AnyPool, name: &str, state: &A) -> Response {
    let path = format!("/admin/{name}");
    let running = state
        .running_provider()
        .map(|(base_url, model)| crate::admin_api::Running::new(base_url, model));
    match crate::admin_api::route(pool, &path, running.as_ref()).await {
        Ok(Some(answer)) => json_response(answer.status, &answer.body),
        Ok(None) => error_response(ApiErrorCode::NotFound, "no such window surface"),
        Err(error) => {
            tracing::error!(%error, name, "a window read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// Resolves the dashboard range query to a half-open Unix interval.
fn usage_range(query: &str) -> std::result::Result<(String, i64, i64), &'static str> {
    let range = query_value(query, "range").unwrap_or("1h");
    let seconds = match range {
        "1h" => 3_600,
        "24h" => 86_400,
        "7d" => 604_800,
        _ => return Err("range is 1h, 24h, or 7d"),
    };
    let to = aerie_core::now_unix();
    Ok((range.to_owned(), to.saturating_sub(seconds), to))
}

/// Renders one totals row in the shape every consumer uses.
fn usage_totals_json(totals: &aerie_store::usage_events::Totals) -> serde_json::Value {
    serde_json::json!({
        "calls": totals.calls,
        "input_tokens": totals.input_tokens,
        "output_tokens": totals.output_tokens,
        "tokens": totals.tokens(),
        "cost_micros": totals.cost_micros,
        "unpriced_calls": totals.unpriced_calls,
    })
}

/// Renders one grouped row.
fn usage_groups_json(groups: &[aerie_store::usage_events::GroupBucket]) -> serde_json::Value {
    serde_json::Value::Array(
        groups
            .iter()
            .map(|group| {
                serde_json::json!({
                    "key": group.key,
                    "totals": usage_totals_json(&group.totals),
                })
            })
            .collect(),
    )
}

/// Reads the ledger for the dashboard's Overview and Costs surfaces.
async fn usage_read(
    pool: &sqlx::AnyPool,
    name: &str,
    query: &str,
    range: &str,
    from: i64,
    to: i64,
) -> aerie_core::Result<serde_json::Value> {
    let totals = aerie_store::usage_events::totals(pool, from, to).await?;
    if name == "runs" {
        let runs = aerie_store::usage_events::by_run(pool, from, to, 100).await?;
        let rows = runs
            .iter()
            .map(|run| {
                serde_json::json!({
                    "run_id": run.run_id,
                    "synthetic": run.synthetic,
                    "bot_id": run.bot_id,
                    "model": run.model,
                    "provider": run.provider,
                    "calls": run.calls,
                    "input_tokens": run.input_tokens,
                    "output_tokens": run.output_tokens,
                    "tokens": run.input_tokens.saturating_add(run.output_tokens),
                    "cost_micros": run.cost_micros,
                    "unpriced_calls": run.unpriced_calls,
                    "unpriced": run.unpriced,
                    "started_at": run.started_at,
                    "finished_at": run.finished_at,
                    "status": run.status,
                })
            })
            .collect::<Vec<_>>();
        return Ok(serde_json::json!({
            "range": range,
            "from": from,
            "to": to,
            "runs": serde_json::Value::Array(rows),
        }));
    }
    if name == "usage" {
        let group = query_value(query, "group").unwrap_or("agent");
        let groups = match group {
            "agent" => aerie_store::usage_events::by_agent(pool, from, to).await?,
            "model" => aerie_store::usage_events::by_model(pool, from, to).await?,
            "provider" => aerie_store::usage_events::by_provider(pool, from, to).await?,
            "user" => aerie_store::usage_events::by_user(pool, from, to).await?,
            "project" => aerie_store::usage_events::by_project(pool, from, to).await?,
            "hour" => {
                let hours = aerie_store::usage_events::by_hour(pool, from, to).await?;
                let buckets = hours
                    .iter()
                    .map(|hour| {
                        serde_json::json!({
                            "hour": hour.hour,
                            "totals": usage_totals_json(&hour.totals),
                        })
                    })
                    .collect();
                return Ok(serde_json::json!({
                    "range": range,
                    "from": from,
                    "to": to,
                    "group": group,
                    "totals": usage_totals_json(&totals),
                    "buckets": serde_json::Value::Array(buckets),
                }));
            }
            _ => {
                return Err(aerie_core::AerieError::Invalid(
                    "group is agent, model, provider, user, project, or hour".to_owned(),
                ));
            }
        };
        return Ok(serde_json::json!({
            "range": range,
            "from": from,
            "to": to,
            "group": group,
            "totals": usage_totals_json(&totals),
            "groups": usage_groups_json(&groups),
        }));
    }
    let hours = aerie_store::usage_events::by_hour(pool, from, to).await?;
    let agents = aerie_store::usage_events::by_agent(pool, from, to).await?;
    let active = aerie_store::usage_events::active(pool).await?;
    // The queue and the approvals are the two counts the overview's attention area promises. Both
    // are reads of tables the hub already keeps; a failed read is zero here rather than a failed
    // dashboard, and the caller can tell an empty queue from an unreadable one by the read's error.
    let queue_depth = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => {
            let owner_id = owner.user_id.to_string();
            aerie_store::message_queue::waiting_for(pool, &owner_id)
                .await
                .unwrap_or(0)
        }
        Err(_) => 0,
    };
    let approvals_pending = aerie_store::approvals::pending_count(pool)
        .await
        .unwrap_or(0);
    let active_json = active
        .iter()
        .map(|event| {
            serde_json::json!({
                "id": event.id,
                "run_id": event.run_id,
                "bot_id": event.bot_id,
                "model": event.model,
                "input_tokens": event.input_tokens,
                "output_tokens": event.output_tokens,
                "cost_micros": event.cost_micros,
                "estimated": event.estimated,
                "started_at": event.started_at,
                "status": event.status,
            })
        })
        .collect();
    Ok(serde_json::json!({
        "range": range,
        "from": from,
        "to": to,
        "totals": usage_totals_json(&totals),
        "hours": hours.iter().map(|hour| serde_json::json!({
            "hour": hour.hour,
            "totals": usage_totals_json(&hour.totals),
        })).collect::<Vec<_>>(),
        "agents": usage_groups_json(&agents),
        "active": serde_json::Value::Array(active_json),
        "queue_depth": queue_depth,
        "approvals_pending": approvals_pending,
    }))
}

/// Answers a rename.
async fn rename<A: Api>(state: &A, raw: &[u8], end: usize, peer: SocketAddr) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the installation can be renamed from the machine it runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no name to change");
    };
    #[derive(serde::Deserialize)]
    struct Request {
        name: String,
    }
    let Ok(request) = serde_json::from_slice::<Request>(&raw[end..]) else {
        return error_response(ApiErrorCode::InvalidRequest, "the body is not a name");
    };
    match aerie_store::settings::set_app_name(pool, &request.name).await {
        Ok(name) => json_response(200, &serde_json::json!({ "name": name })),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the bots, vault, and team routes: the window's own lists, its one place to store a secret,
/// and the teams a person manages.
///
/// Loopback reads and writes for the same reason `/providers` is (ADR 0037). No answer carries a
/// secret value: a vault entry is its name, its description, and which of the three vaults it is in.
#[allow(clippy::too_many_arguments)]
async fn workspace_route<A: Api>(
    state: &A,
    method: &str,
    path: &str,
    target: &str,
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the window's bots and vaults are changed from the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no store");
    };
    if method != "GET" && method != "POST" {
        return method_not_allowed("use GET or POST");
    }
    let body = (method == "POST").then(|| raw.get(end..).unwrap_or_default());
    if let Some(response) = workspace_bot_route(state, pool, path, target, body, options).await {
        return response;
    }
    workspace_other_route(pool, method, path, target, body, options).await
}

/// The bot, message, team, and network paths.
async fn workspace_bot_route<A: Api>(
    state: &A,
    pool: &sqlx::AnyPool,
    path: &str,
    target: &str,
    body: Option<&[u8]>,
    options: &Options,
) -> Option<Response> {
    let answer = if path == crate::workspace::BOTS {
        crate::workspace::bots(pool, options.data_dir.as_deref(), body).await
    } else if path == crate::workspace::BOT_PERMISSIONS {
        crate::workspace::bot_permissions(pool, body.unwrap_or_default()).await
    } else if path == crate::workspace::BOT_NETWORK {
        crate::workspace::bot_network(pool, body.unwrap_or_default()).await
    } else if path == crate::workspace::BOT_WORKSPACE {
        let Some(data_dir) = options.data_dir.as_deref() else {
            return Some(error_response(
                ApiErrorCode::NotFound,
                "this hub has no data directory",
            ));
        };
        crate::workspace::bot_workspace(pool, data_dir, body.unwrap_or_default()).await
    } else if path == crate::workspace::APPEARANCE {
        crate::workspace::appearance(pool, body.unwrap_or_default()).await
    } else if path == crate::workspace::COMPUTER {
        crate::workspace::computer(
            pool,
            state.sessions(),
            options.data_dir.as_deref(),
            body.unwrap_or_default(),
        )
        .await
    } else if path == crate::workspace::SCHEDULES {
        crate::workspace::schedules(pool, body).await
    } else if path == crate::workspace::MESSAGES {
        crate::workspace::messages(pool, query_of(target), body).await
    } else if path == crate::workspace::MESSAGES_READ {
        crate::workspace::mark_thread_read(pool, body).await
    } else if path == crate::workspace::RECENT_MESSAGES {
        crate::workspace::recent_messages(pool, query_of(target)).await
    } else if path == crate::workspace::MESSAGE_THREADS {
        crate::workspace::message_threads(pool, query_of(target)).await
    } else if path == crate::workspace::MESSAGE_THREAD {
        crate::workspace::message_thread(pool, query_of(target)).await
    } else if path == crate::workspace::GROUPS {
        crate::workspace::groups(pool, query_of(target), body).await
    } else if path == crate::workspace::TEAMS {
        crate::workspace::teams(pool, body).await
    } else if path == crate::workspace::NETWORK {
        let Some(data_dir) = options.data_dir.as_deref() else {
            return Some(error_response(
                ApiErrorCode::NotFound,
                "this hub has no data directory",
            ));
        };
        crate::workspace::network(pool, data_dir, body).await
    } else {
        return None;
    };
    Some(answer_response(answer))
}

/// The profile, board, routine, lab, and shared-workspace paths, and the vault fallback.
async fn workspace_other_route(
    pool: &sqlx::AnyPool,
    method: &str,
    path: &str,
    target: &str,
    body: Option<&[u8]>,
    options: &Options,
) -> Response {
    let answer = if path == crate::profile::PATH {
        crate::profile::answer(pool, body).await
    } else if path == crate::workspace::UI_PREFERENCES {
        crate::workspace::ui_preferences(pool, body).await
    } else if path == crate::board::PATH {
        crate::board::answer(pool, target, body).await
    } else if path == crate::squad::PATH {
        crate::squad::answer(pool, target, body).await
    } else if path == crate::lab::PATH {
        crate::lab::answer(pool, target, body).await
    } else if path == crate::shared_workspace::PATH {
        if method != "GET" {
            return method_not_allowed(
                "the shared workspace is read only in the window; a bot writes it with a tool",
            );
        }
        if let Some(data_dir) = options.data_dir.as_deref() {
            let _ = aerie_store::squad_workspace::reconcile_disk(pool, data_dir).await;
        }
        crate::shared_workspace::answer(pool, target).await
    } else if path == crate::routine::PATH {
        crate::routine::answer(pool, body).await
    } else {
        let Some(data_dir) = options.data_dir.as_deref() else {
            return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
        };
        crate::workspace::vault(pool, data_dir, query_of(target), body).await
    };
    answer_response(answer)
}

/// Maps one module answer to a response.
fn answer_response(answer: Result<crate::admin_api::Answer>) -> Response {
    match answer {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// The query string of a target, or the empty string.
fn query_of(target: &str) -> &str {
    target.split_once('?').map_or("", |(_, query)| query)
}

/// Answers the pack route: what is installed, and the three acts that install, approve, and enable.
///
/// Loopback only, for the reason `/profile` is: a pack is the installation's, and approving one is a
/// person's act at the machine the hub runs on. The read shows what this build ships and what is
/// installed; the write takes no key, because a pack from a file is installed from the command line
/// where the key that trusts it is named.
///
/// The status distinguishes a refusal from a bad request: a signature that does not verify, or an
/// enable before approval, is `policy_denied` (403), not `invalid_request`, because the request was
/// well formed and the answer is no.
async fn packs_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "a pack is approved at the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no store");
    };
    if method != "GET" && method != "POST" {
        return method_not_allowed("use GET or POST");
    }
    let body = (method == "POST").then(|| raw.get(end..).unwrap_or_default());
    match crate::packs::answer(pool, body).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => {
            let code = match error.code() {
                "policy_denied" | "integrity" => ApiErrorCode::PolicyDenied,
                "not_found" => ApiErrorCode::NotFound,
                "invalid" => ApiErrorCode::InvalidRequest,
                _ => ApiErrorCode::Internal,
            };
            error_response(code, error.message())
        }
    }
}

/// Answers the installation's provider route, which is how the window changes the endpoint it uses.
///
/// A loopback write, like the rename: the peer must be on the machine the hub runs on. The read is
/// open on the same terms, because a window that can change the endpoint has to be able to show
/// what it is changing. The credential in the body is sealed by
/// [`crate::provider_config::update`] and never appears in the answer.
async fn providers_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the installation's provider is changed from the machine it runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no providers");
    };
    if method == "GET" {
        return match crate::provider_config::list(pool).await {
            Ok(answer) => json_response(answer.status, &answer.body),
            Err(error) => {
                tracing::error!(%error, "the provider list failed");
                error_response(ApiErrorCode::Internal, "the read failed")
            }
        };
    }
    if method != "POST" {
        return method_not_allowed("use GET or POST for the installation's provider");
    }
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
    };
    match crate::provider_config::update(pool, data_dir, raw.get(end..).unwrap_or_default()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the installation's routing requirement, including the latency ceiling set in the window.
///
/// Loopback only, like the provider page it belongs to: a policy that excludes a provider is the
/// owner's choice at this machine.
async fn provider_requirement_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the routing requirement is read and changed from the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no providers");
    };
    let answer = match method {
        "GET" => crate::provider_config::requirement(pool).await,
        "POST" => {
            crate::provider_config::update_requirement(pool, raw.get(end..).unwrap_or_default())
                .await
        }
        _ => return method_not_allowed("use GET or POST for the routing requirement"),
    };
    match answer {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the provider-grant route: what an owner has shared, and the changes to it.
///
/// Loopback only, like the provider page it extends: a grant is the owner allowing somebody to
/// spend their provider, and a bot holding a key may not give itself one.
async fn provider_grants_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no providers");
    };
    let answer =
        crate::provider_grants::answer(pool, method, raw.get(end..).unwrap_or_default(), peer)
            .await;
    json_response(answer.status, &answer.body)
}

/// Answers the provider key-pool route.
///
/// The key value is write-only: a read returns labels, states, caps, and usage; a write accepts a
/// credential and seals it before the row exists. Loopback only, like the provider route it extends.
async fn provider_keys_route<A: Api>(
    state: &A,
    method: &str,
    target: &str,
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "provider keys are managed from the machine the hub runs on",
        );
    }
    if method != "GET" && method != "POST" {
        return method_not_allowed("use GET or POST for provider keys");
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no providers");
    };
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
    };
    match crate::provider_config::keys(
        pool,
        data_dir,
        method,
        target,
        raw.get(end..).unwrap_or_default(),
    )
    .await
    {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the privilege card: what is waiting, what stands, and the four answers.
///
/// Loopback only, because the person answering is at the machine the hub runs on, and a card is the
/// one place a grant is given (ADR 0044). Nothing here executes anything.
async fn privileges_route<A: Api>(
    state: &A,
    method: &str,
    path: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "a privilege is answered at the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no privileges");
    };
    if method == "GET" {
        return match crate::privileges::snapshot(pool).await {
            Ok(body) => json_response(200, &body),
            Err(error) => {
                tracing::error!(%error, "the privilege list failed");
                error_response(ApiErrorCode::Internal, "the read failed")
            }
        };
    }
    if method != "POST" {
        return method_not_allowed("use GET or POST for the privilege card");
    }
    if path == crate::privileges::REVOKE_PATH {
        return match crate::privileges::revoke(pool, raw.get(end..).unwrap_or_default()).await {
            Ok(answer) => json_response(answer.status, &answer.body),
            Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
        };
    }
    match crate::privileges::decide(pool, raw.get(end..).unwrap_or_default()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Asks an endpoint which models it serves, using the stored key when the body names no new one.
///
/// It is a loopback route for the same reason the provider write is: the credential it can reach is
/// the installation's, and no other host is the window that runs on this machine.
async fn provider_models_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the installation's provider is read from the machine it runs on",
        );
    }
    if method != "POST" {
        return method_not_allowed("use POST to ask an endpoint which models it serves");
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no providers");
    };
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
    };
    match crate::provider_config::models(pool, data_dir, raw.get(end..).unwrap_or_default()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the model picker: the admitted models and their prices, the reason one was chosen, and a
/// cheaper model that could have done the same work.
///
/// Loopback only, and for the same reason the provider route is: it names what this installation
/// would spend and what it may use, which is a fact for the person at the machine. `POST` remembers
/// one right-sizing answer and changes no route by itself.
async fn model_choice_route<A: Api>(
    state: &A,
    method: &str,
    target: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the model picker is read at the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no model providers");
    };
    if method == "GET" {
        let query = path_query(target);
        let model = query_value(query, "model").map_or_else(String::new, decode_query);
        let provider = query_value(query, "provider").map_or_else(String::new, decode_query);
        let task_class = query_value(query, "task_class").map_or_else(
            || crate::model_choice::DEFAULT_TASK_CLASS.to_owned(),
            decode_query,
        );
        return match crate::model_choice::snapshot(pool, &model, &provider, &task_class).await {
            Ok(body) => json_response(200, &body),
            Err(error) => {
                tracing::error!(%error, "the model fit read failed");
                error_response(ApiErrorCode::Internal, "the read failed")
            }
        };
    }
    if method != "POST" {
        return method_not_allowed("use GET or POST for the model picker");
    }
    match crate::model_choice::decide(pool, raw.get(end..).unwrap_or_default()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Decodes one query value: `%XX` bytes and `+` as a space.
///
/// Model names carry `/` and sometimes `:` and `@`, which a client must encode in a query string.
/// The identifiers this build issues never need it, which is why [`query_value`] does not decode;
/// this is the one surface where the value is a name a provider chose rather than one this build
/// wrote.
pub(crate) fn decode_query(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Answers the model roles: which model plans, works, and does utility calls.
///
/// Loopback only, like the provider route: a role is a choice about this installation's own models,
/// and it names nothing a remote caller should be able to change.
async fn provider_roles_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "the model roles are changed at the machine the hub runs on",
        );
    }
    if method != "POST" {
        return method_not_allowed("use POST to set or clear a model role");
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no model providers");
    };
    match crate::provider_config::update_role(pool, raw.get(end..).unwrap_or_default()).await {
        Ok(answer) => json_response(answer.status, &answer.body),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the project-fit card: what is waiting, and the five answers.
///
/// Loopback only: the person answering is at the machine the hub runs on, and the request that
/// raised the question is already waiting for this answer.
async fn project_fit_route<A: Api>(
    state: &A,
    method: &str,
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if !peer.ip().is_loopback() {
        return error_response(
            ApiErrorCode::PolicyDenied,
            "a project-fit question is answered at the machine the hub runs on",
        );
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no projects");
    };
    if method == "GET" {
        let now = aerie_core::now_unix();
        let _ = aerie_store::project_fit::expire(pool, now).await;
        return match aerie_store::project_fit::pending(pool, now).await {
            Ok(rows) => json_response(
                200,
                &serde_json::json!({
                    "pending": rows.iter().map(|row| {
                        serde_json::json!({
                            "id": row.id,
                            "project": row.project,
                            "category": row.category,
                            "signal": row.signal.as_str(),
                            "reason": row.reason,
                            "alternatives": row.alternatives,
                            "expires_at": row.expires_at,
                            "account_kind": row.account_kind,
                            "account": row.account,
                            "bot": row.bot,
                            "task": row.task,
                        })
                    }).collect::<Vec<_>>(),
                }),
            ),
            Err(error) => {
                tracing::error!(%error, "the project-fit pending list failed");
                error_response(ApiErrorCode::Internal, "the read failed")
            }
        };
    }
    if method != "POST" {
        return method_not_allowed("use GET or POST for the project-fit card");
    }
    #[derive(serde::Deserialize)]
    struct Answer {
        id: String,
        action: String,
        #[serde(default)]
        project: String,
    }
    let Ok(answer) = serde_json::from_slice::<Answer>(raw.get(end..).unwrap_or_default()) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the body needs an id and an action",
        );
    };
    let project = (!answer.project.trim().is_empty()).then_some(answer.project.as_str());
    match aerie_store::project_fit::answer(pool, &answer.id, &answer.action, None, project).await {
        Ok(row) => json_response(
            200,
            &serde_json::json!({
                "id": row.id,
                "state": row.state,
                "action": row.action,
                "switched_to": row.switched_to,
            }),
        ),
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Answers the first-run route, which is the one route that works before an owner exists.
///
/// `GET` says whether the wizard is open. `POST` completes it, and it requires the token the hub
/// printed at startup: the page is reachable before there is any account, so the token is what
/// narrows "whoever can open the port" to "whoever can read the hub's terminal". The token is
/// spent only after the request has passed every check that does not need a write, so a typo does
/// not cost the operator a restart.
async fn setup<A: Api>(
    state: &A,
    method: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    options: &Options,
) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no setup route");
    };
    if method == "GET" {
        return match crate::setup::status(pool).await {
            Ok(status) => json_response(
                200,
                &serde_json::json!({
                    "needs_setup": status.needs_setup,
                    "has_owner": status.has_owner,
                    "has_provider": status.has_provider,
                    "name": status.name,
                    "profiles": status.profiles,
                }),
            ),
            Err(error) => {
                tracing::error!(%error, "the setup status failed");
                error_response(ApiErrorCode::Internal, "the read failed")
            }
        };
    }
    if method != "POST" {
        return method_not_allowed("use GET or POST for the setup route");
    }
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
    };
    let token = headers
        .iter()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case(crate::setup::TOKEN_HEADER)
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default();
    if token.is_empty() {
        return error_response(
            ApiErrorCode::InvalidApiKey,
            "the first run needs the token this hub printed when it started",
        );
    }
    let body = raw.get(end..).unwrap_or_default();
    let run = match parse_first_run(body) {
        Ok(run) => run,
        Err(message) => return error_response(ApiErrorCode::InvalidRequest, &message),
    };
    if let Err(error) = crate::setup::check(&run) {
        return error_response(ApiErrorCode::InvalidRequest, error.message());
    }
    let now = aerie_core::now_unix();
    match crate::setup::spend(pool, &token, now).await {
        Ok(true) => {}
        Ok(false) => {
            return error_response(
                ApiErrorCode::InvalidApiKey,
                "that setup token is not usable: it has expired, or it was already spent",
            );
        }
        Err(error) => {
            tracing::error!(%error, "the setup token could not be spent");
            return error_response(ApiErrorCode::Internal, "the setup token could not be spent");
        }
    }
    match crate::setup::complete(pool, data_dir, &run).await {
        Ok(()) => json_response(200, &serde_json::json!({ "ready": true })),
        Err(error) => {
            tracing::warn!(%error, "the first run failed after its token was spent");
            error_response(ApiErrorCode::InvalidRequest, error.message())
        }
    }
}

/// Reads the body of the first-run route.
///
/// # Errors
///
/// Returns a sentence for the caller when the body is not one object with the fields the wizard
/// asks for. It deliberately does not name the key it did not find, so a refusal is not a form of
/// help to somebody guessing.
fn parse_first_run(body: &[u8]) -> std::result::Result<crate::setup::FirstRun, String> {
    #[derive(serde::Deserialize)]
    struct ProviderRequest {
        name: String,
        kind: String,
        #[serde(default = "default_reasoning")]
        reasoning: String,
        base_url: String,
        #[serde(default)]
        models: Vec<String>,
        #[serde(default)]
        api_key: String,
    }
    #[derive(serde::Deserialize)]
    struct Request {
        owner: String,
        // The desktop first run is passwordless and sends an empty password; a client that omits
        // the field is the same answer. A non-empty value still follows the existing length rule.
        #[serde(default)]
        password: String,
        #[serde(default)]
        workspace: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        provider: Option<ProviderRequest>,
        // The answer to "How do you work?" (§7.15). Absent is Solo, which is the default product
        // and the answer a client that predates the question gets.
        #[serde(default)]
        profile: String,
        // The pack chosen at "what kind of work do you do most?". Absent is Generic.
        #[serde(default)]
        pack: String,
    }
    let request: Request = serde_json::from_slice(body)
        .map_err(|error| format!("the body is not a first run: {error}"))?;
    Ok(crate::setup::FirstRun {
        owner: request.owner,
        password: request.password,
        workspace: request.workspace,
        name: request.name,
        provider: request.provider.map(|provider| crate::setup::Provider {
            name: provider.name,
            kind: provider.kind,
            reasoning: provider.reasoning,
            base_url: provider.base_url,
            models: provider.models,
            api_key: provider.api_key,
        }),
        profile: request.profile,
        pack: request.pack,
    })
}

/// The reasoning dialect of a first-run body that names none.
fn default_reasoning() -> String {
    "openai".to_owned()
}

/// Answers one admin read.
///
/// A key without the admin role is refused with `403` and no detail, so a chat key
/// cannot enumerate the fleet by trying.
// The request is one thing and its parts are what the router already holds; a struct here would be
// a second spelling of the same eight values for one caller.
#[allow(clippy::too_many_arguments)]
async fn admin<A: Api>(
    state: &A,
    method: &str,
    path: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    // `end` is already past the blank line that separates the head from the body.
    let body_start = end;
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no admin surface");
    };
    let caller = match authenticate(state, headers, peer, path).await {
        Ok((_token, caller)) => caller,
        Err(response) => return response,
    };
    if !caller.admin {
        refuse(state, path, peer).await;
        let answer = crate::admin_api::refused();
        return json_response(answer.status, &answer.body);
    }
    if method == "POST" {
        let Some(data_dir) = options.data_dir.as_deref() else {
            return error_response(ApiErrorCode::NotFound, "this hub has no data directory");
        };
        let body = raw.get(body_start..).unwrap_or_default();
        let actor = caller.user_id.clone();
        return match crate::admin_api::create_provider(pool, data_dir, headers, body, &actor).await
        {
            Ok(answer) => json_response(answer.status, &answer.body),
            Err(error) => {
                tracing::warn!(%error, path, "adding a provider failed");
                error_response(ApiErrorCode::InvalidRequest, error.message())
            }
        };
    }
    let running = state
        .running_provider()
        .map(|(base_url, model)| crate::admin_api::Running::new(base_url, model));
    match crate::admin_api::route(pool, path, running.as_ref()).await {
        Ok(Some(answer)) => json_response(answer.status, &answer.body),
        Ok(None) => error_response(ApiErrorCode::NotFound, "no such admin route"),
        Err(error) => {
            tracing::error!(%error, path, "an admin read failed");
            error_response(ApiErrorCode::Internal, "the read failed")
        }
    }
}

/// Answers one API ping: a trigger started with an API key instead of a signature.
async fn ping<A: Api>(
    state: &A,
    name: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    options: &Options,
    peer: SocketAddr,
) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub serves no pings");
    };
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub serves no pings");
    };
    // The key is the credential. It carries the same rate limit as a chat request,
    // so a ping cannot be used to escape it.
    let (token, caller) = match authenticate(state, headers, peer, "/ping").await {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if !state.allow_request(&caller.key_id) {
        return error_response(ApiErrorCode::RateLimitExceeded, "the key is over its limit");
    }
    let _ = token;
    let body = &raw[end..];
    match crate::hooks::ping(data_dir, pool, name, &caller.key_id, body).await {
        Ok(crate::hooks::Outcome::Accepted) => json_response(202, &json!({"status": "accepted"})),
        Ok(crate::hooks::Outcome::Filtered) => json_response(202, &json!({"status": "filtered"})),
        Ok(crate::hooks::Outcome::Refused(refusal)) => {
            let message = match refusal {
                crate::hooks::Refusal::Unknown => "no such trigger",
                crate::hooks::Refusal::Stale => "the timestamp is missing or outside the window",
                crate::hooks::Refusal::Signature => "a ping needs no signature",
                crate::hooks::Refusal::TooLarge => "the body is too large",
                crate::hooks::Refusal::Replay => "this event was already accepted",
                crate::hooks::Refusal::RateLimited => "this trigger is over its rate limit",
                crate::hooks::Refusal::Schema => {
                    "the body does not hold the keys this trigger requires"
                }
                crate::hooks::Refusal::Gate => "the hub refused the work",
                crate::hooks::Refusal::Unavailable => "the hub is not serving",
            };
            let code = if refusal.status() >= 500 {
                ApiErrorCode::Internal
            } else {
                ApiErrorCode::InvalidRequest
            };
            error_response(code, message)
        }
        Err(error) => {
            tracing::error!(%error, "a ping failed");
            error_response(ApiErrorCode::Internal, "the ping failed")
        }
    }
}

/// Answers one webhook request.
///
/// A hook takes no API key: its signature is the credential, and the secret that
/// makes it is derived from the master key. It writes no chat history and reaches
/// no provider, so it is not part of the OpenAI surface.
async fn hook<A: Api>(
    state: &A,
    name: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    options: &Options,
) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub serves no hooks");
    };
    let Some(data_dir) = options.data_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "this hub serves no hooks");
    };
    let body = &raw[end..];
    let key_path = data_dir.join("master.key");
    let master = match aerie_store::MasterKey::load_or_create(&key_path) {
        Ok(master) => master,
        Err(error) => {
            tracing::error!(%error, "a hook cannot be verified without the master key");
            return error_response(ApiErrorCode::Internal, "the hook secret is unavailable");
        }
    };
    let pairs: Vec<(String, String)> = headers
        .iter()
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    match crate::hooks::handle(data_dir, pool, &master, name, &pairs, body).await {
        Ok(crate::hooks::Outcome::Accepted) => json_response(202, &json!({"status": "accepted"})),
        Ok(crate::hooks::Outcome::Filtered) => json_response(202, &json!({"status": "filtered"})),
        Ok(crate::hooks::Outcome::Refused(refusal)) => {
            let message = match refusal {
                crate::hooks::Refusal::Unknown => "no such hook",
                crate::hooks::Refusal::Stale => "the timestamp is missing or outside the window",
                crate::hooks::Refusal::Signature => "the signature does not match",
                crate::hooks::Refusal::TooLarge => "the body is too large",
                crate::hooks::Refusal::Replay => "this event was already accepted",
                crate::hooks::Refusal::RateLimited => "this trigger is over its rate limit",
                crate::hooks::Refusal::Schema => {
                    "the body does not hold the keys this trigger requires"
                }
                crate::hooks::Refusal::Gate => "the hub refused the work",
                crate::hooks::Refusal::Unavailable => "the hub is not serving",
            };
            let code = if refusal.status() >= 500 {
                ApiErrorCode::Internal
            } else {
                ApiErrorCode::InvalidRequest
            };
            error_response(code, message)
        }
        Err(error) => {
            tracing::error!(%error, "a hook failed");
            error_response(ApiErrorCode::Internal, "the hook failed")
        }
    }
}

/// Runs one conversation turn through the tool loop, or says it cannot.
///
/// `None` means "this hub cannot do tools for this request", and the caller forwards it exactly as it
/// always did. That is deliberately not an error: a hub with no machine, no bot, or no data directory
/// is a conversation that can talk and cannot act, and refusing the message would break the product to
/// advertise a feature.
///
/// The requirements are all facts rather than wishes: a named bot, a data directory to find its
/// workspace in, and a **machine that can take work** — an active row with an agent connected — for
/// the job to run on.
#[allow(clippy::too_many_arguments)]
async fn tools_turn<A: Api>(
    state: &A,
    data_dir: Option<&std::path::Path>,
    user_id: &str,
    project: Option<&str>,
    destination: &Destination,
    bot_name: Option<&str>,
    conversation: Option<&str>,
    body: &[u8],
) -> Option<Response> {
    let bot_name = bot_name?.trim();
    if bot_name.is_empty() {
        return None;
    }
    let data_dir = data_dir?;
    let pool = state.pool()?;
    let bot = aerie_store::bots::resolve(pool, bot_name).await.ok()?;
    // The machine: any that can take work. A hub with none falls back to talking, which is the
    // honest answer when the tools have nowhere to run.
    let machine = crate::dispatch::targets(pool, state.sessions())
        .await
        .ok()?
        .into_iter()
        .next()?;
    let workspace = aerie_store::bots::workspace_path(&data_dir.join("workspaces"), &bot);
    // The workspace has to exist before a job can be started in it, and this is the same directory
    // the route creates — one call, so the two cannot disagree.
    if tokio::fs::create_dir_all(&workspace).await.is_err() {
        return None;
    }
    let messages = messages_of(body)?;
    // §7.35: memory is excluded from an external call unless the conversation enables it. The
    // entries are read either way, so the switch is the only thing that decides whether they leave
    // this machine — a query that ran only when enabled could not be proved to be the only gate.
    let memory_on = memory_enabled(body);
    let memory_key = workspace
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let entries = aerie_store::memory::search(
        pool,
        &aerie_store::memory::Filter {
            scope_key: (!memory_key.is_empty()).then_some(memory_key.as_str()),
            limit: 10,
            ..aerie_store::memory::Filter::default()
        },
    )
    .await
    .unwrap_or_default();
    let messages = outbound_messages(messages, memory_on, &entries);
    // ADR 0052: the catalogue is read per turn, so an installed plugin's tools are offered and a
    // quarantine takes effect without a restart.
    let tools = crate::tools::catalogue_with_plugins(pool).await;
    let provider_row = aerie_store::providers::by_base_url(pool, &destination.base_url)
        .await
        .ok()
        .flatten();
    let config = aerie_llm::Config {
        base_url: destination.base_url.clone(),
        api_key: aerie_llm::SecretKey::new(&destination.key),
        model: destination.model.clone().unwrap_or_else(|| {
            // The body's model, when the destination did not choose one.
            requested_model(body).unwrap_or_else(|| crate::route::AUTO.to_owned())
        }),
        reasoning_effort: None,
        reasoning_dialect: provider_row
            .as_ref()
            .map_or(aerie_llm::ReasoningDialect::OpenAi, |row| {
                crate::provider_config::client_dialect(row.reasoning)
            }),
        tools: tools.clone(),
        headers: Vec::new(),
    };
    let mut config = config;
    // This call offers tools, so a model whose function calls refuse a level gets the tool ladder.
    if let Some(row) = &provider_row {
        config.reasoning_effort = crate::reasoning::resolve(
            pool,
            &row.id,
            &config.model,
            requested_reasoning(body).as_deref(),
            true,
        )
        .await
        .ok()
        .flatten();
    }
    if config.validate().is_err() {
        return None;
    }
    // One running row for the whole turn: the loop may ask the model several times, and the person
    // watching sees one task. Its final numbers are the aggregated report the loop returns.
    let call = UsageCall::begin(
        pool,
        user_id,
        Some(&bot.id),
        project,
        provider_row.as_ref().map(|row| row.id.as_str()),
        provider_row.as_ref().map_or("", |row| row.name.as_str()),
        &config.model,
        "chat",
        &uuid::Uuid::new_v4().to_string(),
        messages_input_estimate(&messages),
    )
    .await;
    let delegation = aerie_store::settings::subtask_delegation(pool)
        .await
        .unwrap_or(true);
    let gate = crate::tools::Gate {
        subject: bot.name.clone(),
        pool: pool.clone(),
        patience: std::time::Duration::from_secs(CARD_WAIT_SECS),
    };
    let executor = crate::tools::Admin {
        data_dir: data_dir.to_path_buf(),
        machine: machine.id.clone(),
        workspace,
        image: bot.image.clone(),
        network: aerie_store::bots::network_policy(&bot).to_owned(),
        // The gate, so a command **on this machine** raises a card and a command in the container
        // does not (ADR 0045).
        gate: Some(gate.clone()),
        memory: memory_on,
        consent: std::time::Duration::from_secs(CARD_WAIT_SECS),
        timeout: std::time::Duration::from_secs(TOOL_TIMEOUT_SECS),
        delegation,
        project: project.map(str::to_owned),
        // The model this turn is answering with. A subtask keeps it so a failed schema check can
        // retry on the parent's model rather than inventing one.
        model: config.model.clone(),
        // The stored conversation, so the window can draw this turn's subtasks under it.
        conversation: conversation.map(str::to_owned),
    };
    let tool_loop = crate::tools::Loop {
        config: &config,
        tools,
        executor,
        pool: Some(pool),
        // The live feed the window reads while this turn runs. The actor is the bot that owns the
        // turn, so every event can be attributed without the window guessing from a colour.
        trace: state
            .trace()
            .map(|log| crate::trace::TraceSink::new(log, &bot.name)),
        // The stop control: a token this turn can be interrupted through, and the registry the
        // window's `/window/cancel` write reads. The loop publishes the token under its run id.
        cancel: state.cancels().map(|_| crate::cancel::Cancel::new()),
        cancels: state.cancels(),
        key_id: destination.key_id.as_deref(),
        // The same bot and store the gate names: this is where the budget and project scope are
        // read before the first model call.
        gate: Some(gate),
        project: project.map(str::to_owned),
    };
    match tool_loop.run(messages).await {
        Ok(turn) => {
            call.finish(pool, turn.usage, "done").await;
            // The turn may have asked the model several times; the key's ledger gets the whole
            // turn once, under the model it was routed to. This is what the daily and monthly caps
            // read for bot turns, which used to leave the pool's usage at zero.
            if let (Some(key_id), Some(provider_row)) =
                (destination.key_id.as_deref(), provider_row.as_ref())
            {
                let day = crate::cli::utc_day(aerie_core::now_unix());
                let input = i64::try_from(turn.usage.input_tokens).unwrap_or(i64::MAX);
                let output = i64::try_from(turn.usage.output_tokens).unwrap_or(i64::MAX);
                let cost = aerie_store::prices::cost_micros(
                    pool,
                    &provider_row.id,
                    &config.model,
                    input,
                    output,
                )
                .await
                .ok()
                .flatten()
                .unwrap_or(0);
                if let Err(error) = aerie_store::provider_keys::record(
                    pool,
                    key_id,
                    destination.call_id.as_deref(),
                    &aerie_store::provider_keys::Spend {
                        provider_id: &provider_row.id,
                        model: &config.model,
                        day: &day,
                        input_tokens: input,
                        output_tokens: output,
                        cost_micros: cost,
                    },
                )
                .await
                {
                    tracing::warn!(%error, "cannot record a provider key's usage");
                }
            }
            Some(Response {
                status: 200,
                content_type: "application/json",
                // The shape the OpenAI route returns, because the window parses this as one: a completion
                // with one choice and no usage of its own, since the loop does not add up what the
                // provider reported.
                body: serde_json::to_vec(&serde_json::json!({
                    "model": config.model,
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": turn.content },
                        "finish_reason": "stop",
                    }],
                    // What the assistant did on the way, under our own key so an OpenAI client ignores it:
                    // a reply that says "done" without saying what was done is one nobody can check.
                    "aerie": {
                        "calls": turn.calls.iter().map(|call| serde_json::json!({
                            "tool": call.tool,
                            "action": call.action,
                            "decision": call.decision,
                        })).collect::<Vec<_>>(),
                    },
                }))
                .unwrap_or_default(),
                headers: Vec::new(),
                events: None,
                stream: None,
            })
        }
        Err(error) => {
            maybe_quarantine(pool, destination.key_id.as_deref(), &error).await;
            call.finish_without_report(pool, failure_status(&error))
                .await;
            // A stop is not a refusal: the client has to be able to tell the two apart, or a
            // person who pressed Stop would be shown a policy message and a prompt removed from
            // their conversation.
            let code = if crate::cancel::is_cancelled(&error) {
                ApiErrorCode::Cancelled
            } else {
                ApiErrorCode::PolicyDenied
            };
            Some(error_response(code, error.message()))
        }
    }
}

/// One model call in the usage ledger, from its running estimate to its reported finish.
///
/// The row is written when the call starts, so the dashboard's active list and the hub badge show a
/// live number. [`finish`](Self::finish) updates that same row rather than adding a second one; a
/// start that could not be written falls back to one final row, so a busy ledger never loses the
/// spend and never duplicates it either.
/// Quarantines a pool key after a provider refusal, and records it.
///
/// 401 and 403 mean the credential is not accepted; a 429 is a pace problem. Only the chosen key is
/// quarantined, never the pool. The provider's own key has no key id and is untouched.
async fn maybe_quarantine(pool: &sqlx::AnyPool, key_id: Option<&str>, error: &AerieError) {
    let Some(key_id) = key_id else {
        return;
    };
    let text = error.message();
    let (seconds, reason) = if text.contains("HTTP 401") {
        (crate::route::quarantine_seconds("401"), "401")
    } else if text.contains("HTTP 403") {
        (crate::route::quarantine_seconds("403"), "403")
    } else if text.contains("HTTP 429") {
        (crate::route::quarantine_seconds("429"), "429")
    } else {
        return;
    };
    if let Err(error) = aerie_store::provider_keys::quarantine(pool, key_id, seconds, reason).await
    {
        tracing::warn!(%error, "cannot quarantine a provider key");
        return;
    }
    let _ = aerie_store::append_audit(
        pool,
        None,
        None,
        "provider.key.auto_quarantine",
        &serde_json::json!({"key_id": key_id, "reason": reason, "seconds": seconds}),
    )
    .await;
}

struct UsageCall {
    /// The running row's identifier, or `None` when the start write failed.
    id: Option<String>,
    run_id: String,
    user_id: String,
    bot_id: Option<String>,
    project_id: Option<String>,
    provider_id: Option<String>,
    provider: String,
    model: String,
    kind: String,
    started_at: i64,
    estimated_input: i64,
}

/// The token estimate the ledger stores before a provider reports.
///
/// The same rule the router and the context meter use: four bytes to a token, rounded up. It is
/// marked `estimated` on the row, so a reader never mistakes it for a provider's count.
fn estimate_tokens(text: &str) -> i64 {
    aerie_store::routing::limits_for(text).input_tokens
}

/// The input estimate for a tool turn, summed over the conversation it sends.
fn messages_input_estimate(messages: &[aerie_llm::ChatMessage]) -> i64 {
    messages
        .iter()
        .map(|message| {
            let content = match message {
                aerie_llm::ChatMessage::System { content }
                | aerie_llm::ChatMessage::User { content }
                | aerie_llm::ChatMessage::Assistant { content, .. }
                | aerie_llm::ChatMessage::Tool { content, .. } => content,
            };
            estimate_tokens(content)
        })
        .fold(0_i64, i64::saturating_add)
}

/// The state a failed call takes: a policy refusal is `refused`, anything else is `failed`.
fn failure_status(error: &AerieError) -> &'static str {
    match error {
        AerieError::PolicyDenied(_) => "refused",
        _ => "failed",
    }
}

impl UsageCall {
    /// Writes the running row and returns the handle that finishes it.
    #[allow(clippy::too_many_arguments)]
    async fn begin(
        pool: &sqlx::AnyPool,
        user_id: &str,
        bot_id: Option<&str>,
        project_id: Option<&str>,
        provider_id: Option<&str>,
        provider: &str,
        model: &str,
        kind: &str,
        run_id: &str,
        estimated_input: i64,
    ) -> Self {
        let started_at = aerie_core::now_unix();
        let new = aerie_store::usage_events::New {
            run_id: Some(run_id),
            task_id: None,
            conversation_id: None,
            bot_id,
            user_id: Some(user_id),
            project_id,
            provider_id,
            provider,
            model,
            kind,
            input_tokens: estimated_input,
            output_tokens: 0,
            cost_micros: 0,
            estimated: true,
            started_at,
            finished_at: None,
            status: "running",
        };
        let id = match aerie_store::usage_events::record(pool, &new).await {
            Ok(row) => Some(row.id),
            Err(error) => {
                tracing::warn!(%error, "cannot record a running model call in the usage ledger");
                None
            }
        };
        Self {
            id,
            run_id: run_id.to_owned(),
            user_id: user_id.to_owned(),
            bot_id: bot_id.map(str::to_owned),
            project_id: project_id.map(str::to_owned),
            provider_id: provider_id.map(str::to_owned),
            provider: provider.to_owned(),
            model: model.to_owned(),
            kind: kind.to_owned(),
            started_at,
            estimated_input,
        }
    }

    /// Replaces the estimate with the provider's report, in the same row.
    async fn finish(&self, pool: &sqlx::AnyPool, usage: aerie_llm::TokenUsage, status: &str) {
        let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
        let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
        let cost = match self.provider_id.as_deref() {
            Some(provider_id) => {
                aerie_store::prices::cost_micros(pool, provider_id, &self.model, input, output)
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        self.write(
            pool,
            input,
            output,
            cost.unwrap_or(0),
            cost.is_none(),
            status,
        )
        .await;
    }

    /// Ends a call that failed before reporting usage, keeping its running row.
    ///
    /// The input estimate stays, the output is zero, and the cost is unknown rather than invented.
    async fn finish_without_report(&self, pool: &sqlx::AnyPool, status: &str) {
        self.write(pool, self.estimated_input, 0, 0, true, status)
            .await;
    }

    /// Updates the running row, or writes one final row when the start could not be written.
    async fn write(
        &self,
        pool: &sqlx::AnyPool,
        input: i64,
        output: i64,
        cost_micros: i64,
        estimated: bool,
        status: &str,
    ) {
        let finished_at = Some(aerie_core::now_unix());
        if let Some(id) = &self.id {
            let finish = aerie_store::usage_events::Finish {
                input_tokens: input,
                output_tokens: output,
                cost_micros,
                estimated,
                status,
                finished_at,
            };
            match aerie_store::usage_events::finish(pool, id, &finish).await {
                Ok(_) => return,
                Err(error) => {
                    tracing::warn!(%error, "cannot finish a model call in the usage ledger");
                    return;
                }
            }
        }
        let new = aerie_store::usage_events::New {
            run_id: Some(&self.run_id),
            task_id: None,
            conversation_id: None,
            bot_id: self.bot_id.as_deref(),
            user_id: Some(&self.user_id),
            project_id: self.project_id.as_deref(),
            provider_id: self.provider_id.as_deref(),
            provider: &self.provider,
            model: &self.model,
            kind: &self.kind,
            input_tokens: input,
            output_tokens: output,
            cost_micros,
            estimated,
            started_at: self.started_at,
            finished_at,
            status,
        };
        if let Err(error) = aerie_store::usage_events::record(pool, &new).await {
            tracing::warn!(%error, "cannot record a model call in the usage ledger");
        }
    }
}

/// True when the conversation asked for its memory to be put in front of the model.
///
/// The switch is a key **this hub reads and does not forward**: `{"aerie": {"memory": true}}` in the
/// request body. It is per request because the hub has no session, and the conversation is named by
/// the client — the same rule the message queue follows.
///
/// The default is `false`. §7.35 says memory is excluded from external model calls unless the user
/// enables it for the conversation, and a default that is on is a default that sent a sentence a
/// person kept for themselves to a provider they did not name.
fn memory_enabled(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value["aerie"]["memory"].as_bool())
        .unwrap_or(false)
}

/// Puts the memory block in front of the conversation, when the conversation enabled it.
///
/// A pure function so the switch is provable without a provider, a socket, or a store: the test
/// hands it entries that carry a distinctive word and asserts the word is absent from the default
/// request and present when enabled. A system message is used because it is the role a provider
/// treats as setup rather than as something the person said.
fn outbound_messages(
    messages: Vec<aerie_llm::ChatMessage>,
    enabled: bool,
    entries: &[aerie_store::memory::Entry],
) -> Vec<aerie_llm::ChatMessage> {
    let Some(block) = enabled
        .then(|| aerie_store::memory::preface(entries))
        .flatten()
    else {
        return messages;
    };
    let mut out = Vec::with_capacity(messages.len() + 1);
    out.push(aerie_llm::ChatMessage::System { content: block });
    out.extend(messages);
    out
}

/// Reads the conversation out of a chat request.
///
/// Only the three roles a request may carry, and only as text: a request with a shape this does not
/// understand is a request the loop cannot continue, so it returns `None` and the caller forwards it
/// unchanged.
fn messages_of(body: &[u8]) -> Option<Vec<aerie_llm::ChatMessage>> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let messages = value["messages"].as_array()?;
    if messages.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let role = message["role"].as_str()?;
        // Structured image parts must reach the chosen provider intact. The text-only
        // tool and streaming clients cannot represent them.
        if message["content"].is_array() {
            return None;
        }
        let content = message["content"].as_str().unwrap_or_default().to_owned();
        out.push(match role {
            "system" => aerie_llm::ChatMessage::System { content },
            "user" => aerie_llm::ChatMessage::User { content },
            "assistant" => aerie_llm::ChatMessage::Assistant {
                content,
                tool_calls: Vec::new(),
            },
            _ => return None,
        });
    }
    Some(out)
}

async fn chat<A: Api>(
    state: &A,
    method: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
    options: &Options,
) -> Response {
    if method != "POST" {
        return method_not_allowed("use POST for /v1/chat/completions");
    }
    let local_owner = loopback_owner(headers, options, peer);
    let (token, authentication, caller) =
        match authenticate_chat(state, headers, options, peer).await {
            Ok(triple) => triple,
            Err(response) => return response,
        };
    let day = crate::cli::utc_day(aerie_core::now_unix());
    // The project is resolved first, because both modes attribute the request to one
    // and both are held to its budget. An unattributed pass-through request would be
    // work the owner cannot see the cost of.
    let (mut project, mut row) = match chat_project(state, &caller, headers).await {
        Ok(project) => project,
        Err(response) => return response,
    };
    // Does the work look like the project it names? The signal is the category the caller states
    // and the categories the project declares. A misfit raises a question that waits for a person:
    // the window's card answers it, the command line answers it, and a request nobody answers is
    // closed as expired rather than refused on the spot.
    if let Err(response) = apply_project_fit(state, &caller, headers, &mut project, &mut row).await
    {
        return response;
    }
    // Does the request name an account the project does not map, or that the named bot or task
    // scope excludes? A permitted account passes without a word. A refusal parks the same question
    // with the `account` signal, and an absent header changes nothing.
    let scoped_bot = named_bot(headers, local_owner);
    let scoped_task = named_task(headers, local_owner);
    let account_scope = aerie_store::accounts::Scope {
        bot: scoped_bot.as_deref(),
        task: scoped_task.as_deref(),
    };
    if let Err(response) = apply_account_fit(
        state,
        &caller,
        headers,
        &mut project,
        &mut row,
        account_scope,
    )
    .await
    {
        return response;
    }
    // The key's model scope is checked before the provider is reached, so a key that
    // may not use a model never spends a token on it.
    if let Some(requested) = requested_model(&raw[end..])
        && let Err(response) = model_allowed(&caller, &requested)
    {
        return response;
    }
    let body = &raw[end..];
    // A pass-through listener forwards the request instead of planning it. The
    // provider is the one this hub is configured with (ADR 0013), so the client's
    // key never picks a destination. The machine header does not apply: the hub runs
    // nothing here, so there is no machine to narrow.
    let response = if options.pass_through {
        pass_through(
            state,
            &caller,
            headers,
            body,
            local_owner,
            project.as_deref(),
            options,
        )
        .await
    } else {
        if let Err(response) = machine_scope(&caller, headers) {
            return response;
        }
        turn(state, &caller.user_id, project.as_deref(), body).await
    };
    let user_id = caller.user_id.as_str();
    if let Some(row) = &row {
        spend_after(state, row, &day, tokens_of(&response.body)).await;
    }
    // `api_keys::verify` returns only the user id, so the key row identifier is
    // not available here. The key id needs a small change to the verify
    // signature that this change does not make. The row keeps the same 12
    // character hint that the key row stores, and the user id.
    record(
        state,
        Some(user_id),
        "api.request",
        &json!({
            "route": CHAT_PATH,
            "api_key_id": token,
            "authentication": authentication,
            "user_id": user_id,
            "project": project,
            "status": response.status,
            "bytes_in": body.len(),
        }),
    )
    .await;
    response
}

/// Resolves the request's project and budget, asking a person when the budget cannot fit.
async fn chat_project<A: Api>(
    state: &A,
    caller: &Caller,
    headers: &[&str],
) -> std::result::Result<(Option<String>, Option<aerie_store::projects::Project>), Response> {
    let mut project = match projects_known(state).await {
        Ok(known) => match project_of(caller, headers, &known) {
            Ok(project) => project,
            Err(response) => return Err(response),
        },
        Err(_) => caller.project.clone(),
    };
    let row = match project_outcome(state, project.as_deref()).await {
        ProjectOutcome::Ready(row) => row,
        ProjectOutcome::Refused(response) => return Err(response),
        ProjectOutcome::Budget(blocked, fit) => {
            let Some(pool) = state.pool() else {
                return Err(error_response(
                    ApiErrorCode::Internal,
                    "the project budget could not be read",
                ));
            };
            let current = project.clone().unwrap_or_default();
            // A budget question has no category of its own; the request's stated one is kept when
            // there is one so a switch still means the same work.
            let category = header_value(headers, CATEGORY_HEADER).unwrap_or("budget");
            match await_project_fit_answer(pool, &current, category, &fit).await {
                Ok(FitOutcome::Continue) => Some(blocked),
                Ok(FitOutcome::Switch(target)) => {
                    if let Some(bound) = caller.project.as_deref()
                        && bound != target
                    {
                        return Err(error_response(
                            ApiErrorCode::PolicyDenied,
                            format!("this API key is bound to the project {bound}, not {target}"),
                        ));
                    }
                    project = Some(target);
                    match project_row(state, project.as_deref()).await {
                        Ok(row) => row,
                        Err(response) => return Err(response),
                    }
                }
                Err(response) => return Err(response),
            }
        }
    };
    Ok((project, row))
}

/// Offers a person the switch when the category does not fit the project the request names.
async fn apply_project_fit<A: Api>(
    state: &A,
    caller: &Caller,
    headers: &[&str],
    project: &mut Option<String>,
    row: &mut Option<aerie_store::projects::Project>,
) -> std::result::Result<(), Response> {
    let (Some(current), Some(category), Some(pool)) = (
        project.clone(),
        header_value(headers, CATEGORY_HEADER),
        state.pool(),
    ) else {
        return Ok(());
    };
    let fit = match aerie_store::project_fit::evaluate(pool, &current, category).await {
        Ok(fit) => fit,
        Err(error) => {
            return Err(error_response(
                ApiErrorCode::InvalidRequest,
                error.message(),
            ));
        }
    };
    if fit.clear {
        return Ok(());
    }
    match await_project_fit_answer(pool, &current, category, &fit).await {
        Ok(FitOutcome::Continue) => Ok(()),
        Ok(FitOutcome::Switch(target)) => {
            // A bound key cannot be switched: the binding is the key's rule and a card is
            // not a second way to change it.
            if let Some(bound) = caller.project.as_deref()
                && bound != target
            {
                return Err(error_response(
                    ApiErrorCode::PolicyDenied,
                    format!("this API key is bound to the project {bound}, not {target}"),
                ));
            }
            *project = Some(target);
            *row = project_row(state, project.as_deref()).await?;
            Ok(())
        }
        Err(response) => Err(response),
    }
}

/// Offers a person the switch when the account a request would use is not mapped to the project.
///
/// An absent account header says nothing and changes nothing. A mapped account passes silently. An
/// unmapped one opens the same waiting question the other signals open, marked `account`, and the
/// answer moves the request or refuses it; nothing moves by itself.
async fn apply_account_fit<A: Api>(
    state: &A,
    caller: &Caller,
    headers: &[&str],
    project: &mut Option<String>,
    row: &mut Option<aerie_store::projects::Project>,
    scope: aerie_store::accounts::Scope<'_>,
) -> std::result::Result<(), Response> {
    let Some(account) = header_value(headers, ACCOUNT_HEADER).map(str::trim) else {
        return Ok(());
    };
    let Some(pool) = state.pool() else {
        return Ok(());
    };
    let Some(current) = project.clone() else {
        return Ok(());
    };
    if account.is_empty() {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            "the account header is empty; name an account or omit it",
        ));
    }
    let kind_text = header_value(headers, ACCOUNT_KIND_HEADER).unwrap_or("mail");
    let Some(kind) = aerie_store::accounts::Kind::parse(kind_text) else {
        return Err(error_response(
            ApiErrorCode::InvalidRequest,
            format!("{kind_text:?} is not an account kind; use mail or calendar"),
        ));
    };
    let fit = match aerie_store::project_fit::evaluate_account(pool, &current, kind, account, scope)
        .await
    {
        Ok(fit) => fit,
        Err(error) => {
            return Err(error_response(
                ApiErrorCode::InvalidRequest,
                error.message(),
            ));
        }
    };
    if fit.clear {
        return Ok(());
    }
    let category = header_value(headers, CATEGORY_HEADER).unwrap_or("account");
    let question = aerie_store::project_fit::open_pending_account(
        pool,
        &current,
        category,
        &fit,
        aerie_store::project_fit::PendingAccount {
            kind,
            account,
            scope,
        },
        PENDING_DECISION_SECS,
    )
    .await;
    let question = match question {
        Ok(question) => question,
        Err(_) => {
            return Err(error_response(
                ApiErrorCode::Internal,
                "the project-fit question could not be recorded",
            ));
        }
    };
    match await_project_fit_question(pool, &current, &fit, &question.id).await {
        Ok(FitOutcome::Continue) => Ok(()),
        Ok(FitOutcome::Switch(target)) => {
            if let Some(bound) = caller.project.as_deref()
                && bound != target
            {
                return Err(error_response(
                    ApiErrorCode::PolicyDenied,
                    format!("this API key is bound to the project {bound}, not {target}"),
                ));
            }
            *project = Some(target);
            *row = project_row(state, project.as_deref()).await?;
            Ok(())
        }
        Err(response) => Err(response),
    }
}

/// Forwards one pass-through request, trying another pool key when the provider refuses one.
async fn pass_through<A: Api>(
    state: &A,
    caller: &Caller,
    headers: &[&str],
    body: &[u8],
    local_owner: bool,
    project: Option<&str>,
    options: &Options,
) -> Response {
    // The window's picker travels in a header of its own, and only the window that started this
    // hub may use it.
    let pin_header = header_value(headers, PIN_HEADER).map(str::to_owned);
    // The bot header is the same rule: the window on this machine names the bot, and any other
    // peer's word for it is ignored rather than refused. Ignoring degrades the call to plain
    // pass-through — a conversation that can talk and cannot act — which is the honest fallback
    // this hub already documents; refusing would break a client that always sends the header.
    let bot = named_bot(headers, local_owner);
    // The window names the stored conversation this turn belongs to, so a subtask the turn
    // delegates is filed under it. The body is OpenAI's and has no room for the identifier.
    let conversation = named_conversation(headers, local_owner);
    // A routed destination may have a pool, and a key the provider refuses is the pool's
    // question: quarantine it and ask the router for another key. A destination with no pool key
    // (the configured provider's own credential) has nothing to try. A streamed refusal is safe
    // to retry as well: the reply has not been returned, so nothing was written to the client, and
    // dropping the reply closes its channel and stops the sender.
    let mut skip: Vec<String> = Vec::new();
    let mut answered: Option<Response> = None;
    for attempt in 0..crate::route::MAX_KEY_ATTEMPTS {
        let destination = match destination(
            state,
            caller,
            body,
            local_owner,
            pin_header.as_deref(),
            &skip,
        )
        .await
        {
            Ok(destination) => destination,
            Err(refusal) => {
                answered = Some(refusal);
                break;
            }
        };
        let (reply, was_forwarded) = match tools_turn(
            state,
            options.data_dir.as_deref(),
            &caller.user_id,
            project,
            &destination,
            bot.as_deref(),
            conversation.as_deref(),
            body,
        )
        .await
        {
            Some(response) => (response, false),
            None => (
                forward(state, &destination, body, bot.as_deref()).await,
                true,
            ),
        };
        if was_forwarded
            && matches!(reply.status, 401 | 403 | 429)
            && let (Some(pool), Some(key_id)) = (state.pool(), destination.key_id.as_deref())
        {
            let reason = format!(
                "the provider answered HTTP {} on a pass-through request",
                reply.status
            );
            crate::route::retire_key(pool, key_id, &reason, &mut skip).await;
            if attempt + 1 < crate::route::MAX_KEY_ATTEMPTS {
                continue;
            }
        }
        answered = Some(reply);
        break;
    }
    answered.unwrap_or_else(|| {
        error_response(
            ApiErrorCode::Internal,
            "the provider keys were all refused on this pass-through request",
        )
    })
}

/// Answers one queue request: list, enqueue, steer, or cancel.
///
/// The queue is per conversation and the conversation is named by the client, because the hub has
/// no other name for it: the window holds a conversation in memory and the API has no session. The
/// caller is authenticated exactly as the chat route authenticates one (ADR 0032), so a queued
/// message is attributed to the account that will spend the tokens, and a key that may not ask for
/// a model is refused here for the same reason it is refused there.
#[allow(clippy::too_many_arguments)]
async fn queue<A: Api>(
    state: &A,
    method: &str,
    target: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
    options: &Options,
) -> Response {
    let (_token, _authentication, caller) =
        match authenticate_chat(state, headers, options, peer).await {
            Ok(triple) => triple,
            Err(response) => return response,
        };
    let Some(pool) = state.pool() else {
        return error_response(
            ApiErrorCode::Internal,
            "this hub has no store, so it cannot hold a queue",
        );
    };
    // The conversation travels in the query string for a read and in the body for a write, so a
    // message body is never in a URL, where it would be logged by every proxy on the way.
    let query = path_query(target);
    let path = target.split('?').next().unwrap_or(target);
    let item = path
        .strip_prefix(QUEUE_ITEM_PREFIX)
        .filter(|rest| !rest.is_empty());
    match (method, item) {
        ("GET", None) => queue_list(pool, query).await,
        ("POST", None) => queue_enqueue(state, &caller, pool, raw, end).await,
        ("POST", Some(id)) => queue_item(state, &caller, pool, raw, end, id).await,
        _ => method_not_allowed("use GET or POST for the queue"),
    }
}

/// Lists the waiting messages of one conversation.
async fn queue_list(pool: &AnyPool, query: &str) -> Response {
    let Some(conversation) = query_value(query, "conversation") else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "name the conversation: /v1/queue?conversation=...",
        );
    };
    match aerie_store::message_queue::open(pool, conversation).await {
        Ok(rows) => json_response(
            200,
            &json!({
                "waiting": rows.len(),
                "messages": rows
                    .iter()
                    .map(|row| json!({
                        "id": row.id,
                        "state": row.state.as_str(),
                        "created_at": row.created_at,
                        "body": row.body,
                    }))
                    .collect::<Vec<_>>(),
            }),
        ),
        Err(error) => error_response(ApiErrorCode::Internal, error.message()),
    }
}

/// Enqueues one message a person said while the assistant was working.
async fn queue_enqueue<A: Api>(
    state: &A,
    caller: &Caller,
    pool: &AnyPool,
    raw: &[u8],
    end: usize,
) -> Response {
    let body = &raw[end..];
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return error_response(ApiErrorCode::InvalidRequest, "the body is not JSON");
    };
    let conversation = value
        .get("conversation")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let message = value
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    match aerie_store::message_queue::enqueue(pool, conversation, &caller.user_id, message).await {
        Ok(id) => {
            let waiting = aerie_store::message_queue::waiting(pool, conversation.trim())
                .await
                .unwrap_or(0);
            record(
                state,
                Some(&caller.user_id),
                "message.queued",
                &json!({"conversation": conversation, "message": id}),
            )
            .await;
            json_response(200, &json!({"id": id, "waiting": waiting}))
        }
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Steers, cancels, or claims one queued message.
async fn queue_item<A: Api>(
    state: &A,
    caller: &Caller,
    pool: &AnyPool,
    raw: &[u8],
    end: usize,
    id: &str,
) -> Response {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&raw[end..]) else {
        return error_response(ApiErrorCode::InvalidRequest, "the body is not JSON");
    };
    let conversation = value
        .get("conversation")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    let action = value
        .get("action")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    // `/v1/queue/next` is the claim a turn makes: it takes the first waiting message and
    // marks it sent, so the same message is not read twice. It is a path rather than an
    // action because it returns a message and the others return a state.
    if id == "next" && action.is_empty() {
        return match aerie_store::message_queue::take_next(pool, &conversation).await {
            Ok(Some(row)) => json_response(
                200,
                &json!({"id": row.id, "body": row.body, "user_id": row.user_id}),
            ),
            Ok(None) => json_response(200, &json!({"id": serde_json::Value::Null})),
            Err(error) => error_response(ApiErrorCode::Internal, error.message()),
        };
    }
    let result = match action {
        "steer" => aerie_store::message_queue::steer(pool, &conversation, id).await,
        "cancel" => aerie_store::message_queue::cancel(pool, &conversation, id).await,
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not an action; use steer or cancel"
        ))),
    };
    match result {
        Ok(()) => {
            record(
                state,
                Some(&caller.user_id),
                if action == "steer" {
                    "message.steered"
                } else {
                    "message.cancelled"
                },
                &json!({"conversation": conversation, "message": id}),
            )
            .await;
            json_response(200, &json!({"id": id, "action": action}))
        }
        Err(error) if error.code() == "not_found" => {
            error_response(ApiErrorCode::NotFound, error.message())
        }
        Err(error) => error_response(ApiErrorCode::InvalidRequest, error.message()),
    }
}

/// Returns the query string of a request target, without the `?`.
fn path_query(target: &str) -> &str {
    target.split_once('?').map_or("", |(_, query)| query)
}

/// Returns the value of one query parameter.
///
/// A query string is not decoded: the conversation identifiers this build issues are hexadecimal,
/// and a decoder would be a parser with its own defects for a value that never needs one.
fn query_value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name && !value.is_empty()).then_some(value)
    })
}

/// Returns the project a request is attributed to, or the refusal its budget earned.
///
/// A project with no cap is returned as it is, and so is a request with no project.
/// A hub without a store cannot count spend, so it attributes and does not refuse.
async fn project_row<A: Api>(
    state: &A,
    project: Option<&str>,
) -> std::result::Result<Option<aerie_store::projects::Project>, Response> {
    let (Some(name), Some(pool)) = (project, state.pool()) else {
        return Ok(None);
    };
    let row = match aerie_store::projects::get(pool, name).await {
        Ok(row) => row,
        Err(error) => {
            return Err(error_response(
                ApiErrorCode::InvalidRequest,
                format!("no project is named {name}: {}", error.message()),
            ));
        }
    };
    let day = crate::cli::utc_day(aerie_core::now_unix());
    match aerie_store::projects::check_budget(pool, &row, &day).await {
        Ok(()) => Ok(Some(row)),
        Err(error) => Err(error_response(
            ApiErrorCode::InsufficientQuota,
            error.message(),
        )),
    }
}

/// What the first project read found.
enum ProjectOutcome {
    /// The project (or none) and its budget are ready for the request.
    Ready(Option<aerie_store::projects::Project>),
    /// The project cannot fit the next call, and this is the question to park.
    Budget(
        aerie_store::projects::Project,
        aerie_store::project_fit::Fit,
    ),
    /// The read or the attribution itself refused the request.
    Refused(Response),
}

/// Answers the parked question with one of the two actions a request can act on.
enum FitOutcome {
    /// Run this request once in the project it named.
    Continue,
    /// Re-attribute the request to another project.
    Switch(String),
}

/// Reads the project and, before any category check, whether its budget can fit the next call.
///
/// A budget that cannot fit is not an immediate refusal: it is the same parked question a category
/// misfit raises, with [`aerie_store::project_fit::Signal::Budget`] and the projects that still have
/// room as the alternatives. A person may let this one call through, move it, or cancel it.
async fn project_outcome<A: Api>(state: &A, project: Option<&str>) -> ProjectOutcome {
    let (Some(name), Some(pool)) = (project, state.pool()) else {
        return ProjectOutcome::Ready(None);
    };
    let row = match aerie_store::projects::get(pool, name).await {
        Ok(row) => row,
        Err(error) => {
            return ProjectOutcome::Refused(error_response(
                ApiErrorCode::InvalidRequest,
                format!("no project is named {name}: {}", error.message()),
            ));
        }
    };
    let day = crate::cli::utc_day(aerie_core::now_unix());
    match aerie_store::project_fit::evaluate_budget(pool, &row.name, &day).await {
        Ok(fit) if fit.clear => ProjectOutcome::Ready(Some(row)),
        Ok(fit) => ProjectOutcome::Budget(row, fit),
        Err(error) => ProjectOutcome::Refused(error_response(
            ApiErrorCode::InvalidRequest,
            error.message(),
        )),
    }
}

/// Opens the project-fit question and waits for a person's answer.
///
/// The row is the one the window's card lists and the command line can read; the wait is bounded by
/// [`PENDING_DECISION_SECS`]. A question nobody answers is closed as `expired`, so a parked request
/// has a deadline rather than a wait that never ends.
async fn await_project_fit_answer(
    pool: &AnyPool,
    current: &str,
    category: &str,
    fit: &aerie_store::project_fit::Fit,
) -> std::result::Result<FitOutcome, Response> {
    let Ok(question) =
        aerie_store::project_fit::open_pending(pool, current, category, fit, PENDING_DECISION_SECS)
            .await
    else {
        return Err(error_response(
            ApiErrorCode::Internal,
            "the project-fit question could not be recorded",
        ));
    };
    await_project_fit_question(pool, current, fit, &question.id).await
}

/// Polls one waiting question until a person answers it or its deadline passes.
async fn await_project_fit_question(
    pool: &AnyPool,
    current: &str,
    fit: &aerie_store::project_fit::Fit,
    id: &str,
) -> std::result::Result<FitOutcome, Response> {
    let deadline = aerie_core::now_unix().saturating_add(PENDING_DECISION_SECS);
    loop {
        let Ok(answered) = aerie_store::project_fit::decision(pool, id).await else {
            return Err(error_response(
                ApiErrorCode::Internal,
                "the project-fit question could not be read",
            ));
        };
        if answered.state != "pending" {
            return match answered.action.as_str() {
                "continue" | "allow" => Ok(FitOutcome::Continue),
                "switch" => Ok(FitOutcome::Switch(
                    answered.switched_to.clone().unwrap_or_default(),
                )),
                other => {
                    let what = match fit.signal {
                        aerie_store::project_fit::Signal::Budget => "the work cannot run",
                        aerie_store::project_fit::Signal::Account => "the account is not mapped to",
                        aerie_store::project_fit::Signal::Category => "the work does not fit",
                    };
                    Err(error_response(
                        ApiErrorCode::PolicyDenied,
                        format!("{what} {current}: {}; the request was {other}", fit.reason),
                    ))
                }
            };
        }
        if aerie_core::now_unix() >= deadline {
            let _ = aerie_store::project_fit::expire(pool, deadline).await;
            return Err(error_response(
                ApiErrorCode::PolicyDenied,
                format!(
                    "nobody answered the project-fit question for {current}: {}",
                    fit.reason
                ),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Adds one request to a project's spend for the day.
///
/// A failure is logged and does not change the answer: the client has the reply, and
/// losing the count is a fault of the hub and not of the request.
async fn spend_after<A: Api>(
    state: &A,
    project: &aerie_store::projects::Project,
    day: &str,
    tokens: i64,
) {
    let Some(pool) = state.pool() else {
        return;
    };
    if let Err(error) = aerie_store::projects::record_spend(pool, &project.id, day, 1, tokens).await
    {
        tracing::warn!(%error, project = %project.name, "a project's spend was not recorded");
    }
}

/// Returns the tokens an OpenAI-shaped answer reports, or zero.
///
/// A streamed answer carries no `usage`, so a streamed request counts as one call and
/// no tokens. The count is the provider's, because the hub does not tokenize.
fn tokens_of(body: &[u8]) -> i64 {
    if body.is_empty() {
        return 0;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return 0;
    };
    let usage = &value["usage"];
    if let Some(total) = usage["total_tokens"].as_i64() {
        return total.max(0);
    }
    let input = usage["prompt_tokens"].as_i64().unwrap_or(0);
    let output = usage["completion_tokens"].as_i64().unwrap_or(0);
    (input + output).max(0)
}

/// Handles one embedding request after the CORS decision.
///
/// The row holds the route and the number of inputs. It never holds the text.
async fn embeddings<A: Api>(
    state: &A,
    method: &str,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    if method != "POST" {
        return method_not_allowed("use POST for /v1/embeddings");
    }
    let (_token, caller) = match authenticate(state, headers, peer, EMBEDDINGS_PATH).await {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let user_id = caller.user_id;

    let body = &raw[end..];
    if body.len() > MAX_BODY_BYTES {
        return too_large_response();
    }
    let (input, count) = match serde_json::from_slice::<EmbeddingRequest>(body) {
        Ok(request) => {
            let input = request.input.into_texts();
            let count = input.len();
            (Some(input), count)
        }
        Err(_) => (None, 0),
    };
    let response = match input {
        None => error_response(
            ApiErrorCode::InvalidRequest,
            "the request body is not a valid embedding request",
        ),
        Some(input) => match state.embed(&user_id, &input).await {
            Ok(vectors) => json_response(200, &EmbeddingResponse::new(state.model(), vectors)),
            Err(error) => {
                tracing::error!(%error, "the embedding request failed");
                error_response(ApiErrorCode::Internal, "the embedding request failed")
            }
        },
    };
    record(
        state,
        Some(&user_id),
        "api.request",
        &json!({
            "route": EMBEDDINGS_PATH,
            "user_id": user_id,
            "input_count": count,
            "status": response.status,
        }),
    )
    .await;
    response
}

/// Checks the API key on one request and returns the token and the user id.
///
/// A request without a valid key gets one refusal row and the reply for the
/// caller.
/// Returns the model name a chat request asked for, when it named one.
///
/// The hub ignores the name — it uses the configured provider model — but a key's
/// scope is written in terms of the name a client sends, so the name is read before
/// the request is answered.
fn requested_model(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    value
        .get("model")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

/// The header that names the project a request is for.
const PROJECT_HEADER: &str = "x-project";

/// The header that names the category of work a request is.
///
/// A project declares the categories it accepts, and this is the caller's claim about the work. It
/// is not a permission and not a measurement: a misfit is answered with the reason and the projects
/// that do declare the category, and a person's answer is remembered in `project_fit_preferences`.
const CATEGORY_HEADER: &str = "x-aerie-category";

/// The header that names the mail or calendar account a request would use.
///
/// The active project maps the accounts it may use. An account it does not map raises the same
/// question a category misfit raises, with the `account` signal, rather than running the work under
/// an account that belongs somewhere else.
const ACCOUNT_HEADER: &str = "x-aerie-account";

/// The header that names the account's kind: `mail` or `calendar`. It defaults to `mail`.
const ACCOUNT_KIND_HEADER: &str = "x-aerie-account-kind";

/// The header that names the task a turn belongs to, for its narrower account scope.
const TASK_HEADER: &str = "x-aerie-task";

/// The path a window reads waiting project-fit questions from and answers them on.
const PROJECT_FIT_PATH: &str = "/project-fit";

/// How long a request waits for an answer to a project-fit question.
const PENDING_DECISION_SECS: i64 = 300;

/// The header that names the model one call should use, from this machine only.
///
/// It exists because a model in the *body* is a name the provider is asked for, and a body may come
/// from anywhere (ADR 0013). The window's picker is a person at the machine the hub runs on saying
/// "answer with this one", which is a different claim and gets its own header so neither rule has to
/// bend for the other (ADR 0038).
const PIN_HEADER: &str = "x-aerie-model";

/// Returns the names of every project, for a header check.
///
/// A hub without a store has no projects, so an `X-Project` header is refused there
/// rather than accepted and forgotten.
async fn projects_known<A: Api>(state: &A) -> Result<Vec<String>> {
    let Some(pool) = state.pool() else {
        return Ok(Vec::new());
    };
    Ok(aerie_store::projects::list(pool)
        .await?
        .into_iter()
        .map(|project| project.name)
        .collect())
}

/// Returns the project a request is attributed to, or a refusal.
///
/// A key bound to a project may not name another, and a name that no project holds is
/// refused rather than silently ignored: an attribution that quietly vanishes is worse
/// than none.
fn project_of(
    caller: &Caller,
    headers: &[&str],
    known: &[String],
) -> std::result::Result<Option<String>, Response> {
    let requested = header_value(headers, PROJECT_HEADER).map(str::to_owned);
    match (caller.project.as_deref(), requested) {
        (Some(bound), Some(named)) if bound != named => Err(error_response(
            ApiErrorCode::PolicyDenied,
            format!("this API key is bound to the project {bound}, not {named}"),
        )),
        (Some(bound), _) => Ok(Some(bound.to_owned())),
        (None, Some(named)) => {
            if !known.iter().any(|project| project == &named) {
                return Err(error_response(
                    ApiErrorCode::InvalidRequest,
                    format!("no project is named {named}"),
                ));
            }
            Ok(Some(named))
        }
        (None, None) => Ok(None),
    }
}

/// The header that narrows which machines a request may target.
const MACHINES_HEADER: &str = "x-aerie-machines";

/// Returns the machines a request may target, or a refusal.
///
/// The key's own scope and the header are both limits, so the answer is their
/// intersection: a key limited to two machines cannot widen itself by sending a
/// header, and a header cannot widen a key.
fn machine_scope(caller: &Caller, headers: &[&str]) -> std::result::Result<Vec<String>, Response> {
    let requested = match header_value(headers, MACHINES_HEADER) {
        Some(value) => {
            let list: Vec<String> = value
                .split(',')
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect();
            if list.is_empty() {
                return Err(error_response(
                    ApiErrorCode::InvalidRequest,
                    "the machine header is empty; name a machine or omit it",
                ));
            }
            list
        }
        None => return Ok(caller.machines.clone()),
    };
    if caller.machines.is_empty() {
        return Ok(requested);
    }
    let allowed: Vec<String> = requested
        .into_iter()
        .filter(|machine| caller.machines.contains(machine))
        .collect();
    if allowed.is_empty() {
        return Err(error_response(
            ApiErrorCode::PolicyDenied,
            "this API key may not target any of the machines in the header",
        ));
    }
    Ok(allowed)
}

/// Returns a refusal when the key may not ask for this model.
fn model_allowed(caller: &Caller, requested: &str) -> std::result::Result<(), Response> {
    if caller.models.is_empty() || caller.models.iter().any(|model| model == requested) {
        return Ok(());
    }
    Err(error_response(
        ApiErrorCode::ModelNotFound,
        format!("this API key may not use the model {requested}"),
    ))
}

/// Reads one signed message from a peer and answers it.
///
/// The body is a JSON object whose `body` field is a *string*: the signature covers
/// exact bytes, and a nested JSON object would have to be canonicalised identically on
/// both sides before it could be signed. A string makes the bytes the sender signed the
/// bytes this side verifies, with nothing in between to disagree about.
///
/// Nothing here reads a body that has not verified. The peer is resolved, the time is
/// checked, and the signature is verified before the `kind` is even parsed, so an
/// unknown message kind never reaches a dispatcher.
async fn federation_message(
    pool: Option<&AnyPool>,
    data_dir: Option<&std::path::Path>,
    raw: &[u8],
    end: usize,
) -> Response {
    let body = &raw[end..];
    if body.len() > MAX_BODY_BYTES {
        return too_large_response();
    }
    let Some(pool) = pool else {
        return error_response(
            ApiErrorCode::Internal,
            "this listener has no store, so it cannot check a peer signature",
        );
    };
    let Ok(envelope) = serde_json::from_slice::<FederationEnvelope>(body) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the message is not a signed peer envelope",
        );
    };
    if let Err(error) = aerie_store::federation::verify(
        pool,
        &envelope.fingerprint,
        &envelope.nonce,
        envelope.issued_at,
        &envelope.body,
        &envelope.signature,
        aerie_core::now_unix(),
    )
    .await
    {
        // The refusal names the reason and never the body: a peer that signed wrongly
        // is told what failed, and an attacker learns nothing about the contents.
        tracing::warn!(%error, "a peer message was refused");
        return error_response(ApiErrorCode::InvalidRequest, error.message());
    }
    let Ok(kind) = serde_json::from_str::<FederationBody>(&envelope.body) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the signed body is not a JSON object with a kind",
        );
    };
    if let Some(response) = peer_refusal(&kind.kind) {
        return response;
    }
    match kind.kind.as_str() {
        "ping" => json_response(
            200,
            &json!({"ok": true, "fingerprint": envelope.fingerprint}),
        ),
        "status" => match peer_status(pool).await {
            Ok(answer) => json_response(200, &answer),
            Err(error) => error_response(ApiErrorCode::Internal, error.message()),
        },
        "job.run" => peer_outcome(delegate(pool, &envelope.fingerprint, &envelope.body).await),
        "job.result" => {
            peer_outcome(accept_result(pool, &envelope.fingerprint, &envelope.body).await)
        }
        "access.request" => {
            peer_outcome(accept_access_request(pool, &envelope.fingerprint, &envelope.body).await)
        }
        "access.decision" => peer_outcome(
            accept_access_decision(pool, data_dir, &envelope.fingerprint, &envelope.body).await,
        ),
        "memory.share" => {
            peer_outcome(accept_memory_share(pool, &envelope.fingerprint, &envelope.body).await)
        }
        "team.reviews" => match peer_reviews(pool, &envelope.fingerprint).await {
            Ok(answer) => json_response(200, &answer),
            Err(error) => json_response(200, &json!({"refused": error.message()})),
        },
        "team.projects" => match peer_projects(pool, &envelope.fingerprint).await {
            Ok(answer) => json_response(200, &answer),
            Err(error) => json_response(200, &json!({"refused": error.message()})),
        },
        other => error_response(
            ApiErrorCode::InvalidRequest,
            format!("{other:?} is not a message kind this installation accepts"),
        ),
    }
}

/// Counts what a peer may ask about without naming anything it does not own.
///
/// The answer is deliberately coarse: a number of machines and a number of open jobs.
/// A peer that wants to see a machine list is asking for a privilege this installation
/// has not decided to give, and a count answers "are you alive and busy" without it.
async fn peer_status(pool: &AnyPool) -> aerie_core::Result<serde_json::Value> {
    let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines WHERE status = 'active'")
        .fetch_one(pool)
        .await?;
    let jobs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE status IN ('queued', 'running')")
            .fetch_one(pool)
            .await?;
    Ok(json!({
        "machines": machines,
        "jobs_open": jobs,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// One memory entry a peer shares (ADR 0051).
#[derive(serde::Deserialize)]
struct SharedMemory {
    id: String,
    text: String,
    kind: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    expires_at: Option<i64>,
}

/// Stores the shared entries one peer sent, skipping what is already here.
///
/// Only `workspace` and `squad` entries travel, and the sender's own export already filters to
/// those; this checks again because a peer is not the authority on what this installation stores.
/// No text is written to the audit: the count and the scope are the fact worth keeping.
async fn accept_memory_share(
    pool: &AnyPool,
    fingerprint: &str,
    body: &str,
) -> aerie_core::Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct Share {
        scope: String,
        scope_key: String,
        #[serde(default)]
        entries: Vec<SharedMemory>,
    }
    let share = serde_json::from_str::<Share>(body)
        .map_err(|_| AerieError::Invalid("the body is not a memory share".to_owned()))?;
    if share.scope_key.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a memory share names the scope it belongs to".to_owned(),
        ));
    }
    let mut imported = 0_u32;
    let mut skipped = 0_u32;
    for entry in &share.entries {
        let new = aerie_store::memory::New {
            text: &entry.text,
            kind: entry.kind.trim(),
            scope: share.scope.trim(),
            scope_key: share.scope_key.trim(),
            source: entry.source.trim(),
            author: entry.author.trim(),
            confidence: entry.confidence.unwrap_or(1.0),
            expires_at: entry.expires_at,
        };
        match aerie_store::memory::import(pool, fingerprint, entry.id.trim(), &new).await? {
            Some(_) => imported += 1,
            None => skipped += 1,
        }
    }
    if let Err(error) = aerie_store::append_audit(
        pool,
        None,
        None,
        "memory.imported",
        &serde_json::json!({
            "peer": fingerprint,
            "scope": share.scope.trim(),
            "scope_key": share.scope_key.trim(),
            "imported": imported,
            "skipped": skipped,
        }),
    )
    .await
    {
        tracing::warn!(%error, "an imported memory share could not be audited");
    }
    Ok(serde_json::json!({
        "imported": imported,
        "skipped": skipped,
    }))
}

/// Answers with the project names one peer's team may see.
///
/// The team comes from the peer's own row and never from the request. A pairing names the team
/// it was made for, so a peer has exactly one answer to this question, and a message that tried
/// to name another team would be a message about a team it was not paired for — there is no
/// field for it on purpose.
///
/// The names are the `team`-visible ones only. §7.45.10 makes a project name the artifact a
/// team may see and keeps everything else behind a binding, so this answer has no identifiers,
/// no repository, and no budget: a peer that wants work done delegates a job.
async fn peer_projects(pool: &AnyPool, fingerprint: &str) -> aerie_core::Result<serde_json::Value> {
    let peer = aerie_store::federation::peer_by_fingerprint(pool, fingerprint).await?;
    let names = aerie_store::teams::peer_visible_projects(pool, &peer.team_id).await?;
    Ok(json!({"projects": names}))
}

/// Answers with the review state of the projects one peer's team may see.
///
/// Counts and role names. A peer can see that a project is shared, and asking how its review is
/// going is the next question; asking who is reviewing is a different one, and this answer
/// carries no member identifier. The team is the one on the peer's row, as it is for the project
/// list, so the scope is decided by pairing.
async fn peer_reviews(pool: &AnyPool, fingerprint: &str) -> aerie_core::Result<serde_json::Value> {
    let peer = aerie_store::federation::peer_by_fingerprint(pool, fingerprint).await?;
    let reviews = aerie_store::reviews::peer_visible_reviews(pool, &peer.team_id).await?;
    let rows: Vec<serde_json::Value> = reviews
        .iter()
        .map(|review| {
            json!({
                "project": review.project,
                "quorum": review.quorum,
                "required_roles": review.required_roles,
                "assignments": review.assignments,
                "pending": review.pending,
                "approved": review.approved,
                "changes_requested": review.changes_requested,
            })
        })
        .collect();
    Ok(json!({"reviews": rows}))
}

/// What one peer asks another to run.
#[derive(serde::Deserialize)]
struct DelegateRequest {
    /// The machine on this installation that should run it.
    machine: String,
    /// The argument vector. Never a shell string.
    argv: Vec<String>,
    /// The working directory on this installation.
    cwd: String,
    /// The requesting hub's job identifier, echoed back so a log can be joined.
    #[serde(default)]
    origin_job: String,
}

/// Accepts a delegated job and queues it on this installation.
///
/// # The policy is this installation's
///
/// A peer cannot raise a job's class by asking. The argv is classified here, by this
/// hub's bundle, and the answer is a refusal for anything a hard deny covers.
///
/// # Only work that needs no approval anywhere
///
/// R2 and R3 need a per-action approval from the owner of the machine. An approval is
/// issued by the hub that owns the machine, and a peer cannot present one that this
/// installation issued; queueing the job and letting it wait for an approval nobody
/// will give would leave a job that never runs and a peer that thinks it was accepted.
/// So delegation carries R0 and R1 only, and an R2 request is refused with a sentence
/// that says the peer must ask a person here.
///
/// # Errors
///
/// Returns the refusal when the body is not a request, when the argv is refused, when
/// the class needs an approval, or when the machine is not active here.
async fn delegate(
    pool: &AnyPool,
    fingerprint: &str,
    body: &str,
) -> aerie_core::Result<serde_json::Value> {
    use aerie_policy::{CapabilitySet, Classified, PolicyBundle, PolicyEngine};
    let request: DelegateRequest = serde_json::from_str(body)
        .map_err(|e| AerieError::Invalid(format!("the job.run body is not a request: {e}")))?;
    if request.argv.is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names an argument vector".to_owned(),
        ));
    }
    if request.cwd.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names a working directory".to_owned(),
        ));
    }
    let bundle = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = CapabilitySet::baseline();
    let engine = PolicyEngine::new(&bundle, &capabilities);
    let classified = engine.classify(&request.argv)?;
    if let Classified::HardDeny(reason) = classified {
        return Err(AerieError::PolicyDenied(format!(
            "this installation refuses that command: {reason}"
        )));
    }
    let risk = classified.risk();
    if risk.always_needs_approval() {
        return Err(AerieError::PolicyDenied(format!(
            "the command is {} and needs an approval issued by this installation; a peer \
             cannot present one, so ask the owner here to allow it",
            risk.label()
        )));
    }
    let active: Option<String> =
        sqlx::query_scalar("SELECT id FROM machines WHERE id = $1 AND status = 'active'")
            .bind(&request.machine)
            .fetch_optional(pool)
            .await?;
    if active.is_none() {
        return Err(AerieError::NotFound(format!(
            "an active machine {} on this installation",
            request.machine
        )));
    }
    let job_id = uuid::Uuid::new_v4().to_string();
    aerie_store::jobs::create_job(
        pool,
        &aerie_store::jobs::NewJob {
            machine_id: &request.machine,
            conversation_id: None,
            argv: &request.argv,
            cwd: &request.cwd,
            env_json: "{}",
            risk_class: risk.as_str(),
            network_policy: "none",
            // The peer is not an account here, so the row names nobody rather than
            // borrowing the owner's name. `origin_job` is what joins the two chains.
            requested_by: None,
            container: None,
            secrets_json: "[]",
        },
        &job_id,
    )
    .await?;
    // The asking hub is a row here only when pairing went both ways. When it did, the
    // answer has an address; when it did not, the row says so and the work still runs.
    let asker = aerie_store::federation::peer_by_fingerprint(pool, fingerprint)
        .await
        .ok()
        .map(|peer| peer.id);
    aerie_store::federation::record_delegation(
        pool,
        &job_id,
        asker.as_deref(),
        fingerprint,
        &request.origin_job,
    )
    .await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "job.delegated_in",
        &json!({
            "job_id": job_id,
            "origin_job": request.origin_job,
            "machine": request.machine,
            "risk_class": risk.as_str(),
            "can_reply": asker.is_some(),
        }),
    )
    .await?;
    Ok(json!({"job": job_id, "risk_class": risk.as_str()}))
}

/// What one peer reports about work this installation asked it to run.
#[derive(serde::Deserialize)]
struct ResultRequest {
    /// The identifier this side minted for the request.
    #[serde(default)]
    origin_job: String,
    /// The peer's own identifier for the job, which is what names the request here.
    remote_job: String,
    /// The peer's status word: `exited`, `failed`, or `cancelled`.
    status: String,
    /// The exit code, when there is one.
    #[serde(default)]
    exit_code: Option<i64>,
    /// The signal that ended it, when one did.
    #[serde(default)]
    signal: Option<i64>,
    /// The reason the peer gave.
    #[serde(default)]
    reason: Option<String>,
    /// The newest bytes of the job's standard output.
    #[serde(default)]
    output_tail: String,
    /// True when the peer cut the output to fit the message.
    #[serde(default)]
    truncated: bool,
}

/// The most output one answer may carry.
///
/// The message travels inside a JSON string inside a signed envelope, so a job that printed a
/// gigabyte must not become a gigabyte on the wire. The peer cuts and says it cut; a peer that
/// sends more than this is refused rather than truncated here, because a silent cut is the
/// kind of thing a reader trusts and should not.
const MAX_RESULT_TAIL: usize = 16 * 1024;

/// Records the answer one peer gave to work this installation asked for.
///
/// The request is found by the peer's own job identifier, so an answer that names nothing is
/// refused: this installation holds one record per question it asked, and a result with no
/// question is a mistake or a message from a peer that never had work here.
///
/// # Errors
///
/// Returns the refusal when the body is not a result, when the tail is above the cap, when the
/// status word is not one a job can end in, or when no request matches.
async fn accept_result(
    pool: &AnyPool,
    fingerprint: &str,
    body: &str,
) -> aerie_core::Result<serde_json::Value> {
    let request: ResultRequest = serde_json::from_str(body)
        .map_err(|e| AerieError::Invalid(format!("the job.result body is not a result: {e}")))?;
    if request.output_tail.len() > MAX_RESULT_TAIL {
        return Err(AerieError::Invalid(format!(
            "the answer carries {} bytes of output and the limit is {MAX_RESULT_TAIL}",
            request.output_tail.len()
        )));
    }
    if !matches!(request.status.as_str(), "exited" | "failed" | "cancelled") {
        return Err(AerieError::Invalid(format!(
            "{:?} is not a status a job can end in",
            request.status
        )));
    }
    let peer = aerie_store::federation::peer_by_fingerprint(pool, fingerprint).await?;
    aerie_store::federation::record_result(
        pool,
        &peer.id,
        &aerie_store::federation::JobResult {
            origin_job: request.origin_job.clone(),
            remote_job: Some(request.remote_job.clone()),
            status: request.status.clone(),
            exit_code: request.exit_code,
            signal: request.signal,
            reason: request.reason.clone(),
            output_tail: request.output_tail,
            truncated: request.truncated,
            received_at: aerie_core::now_unix(),
        },
    )
    .await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "job.result_received",
        &json!({
            "peer": peer.id,
            "origin_job": request.origin_job,
            "remote_job": request.remote_job,
            "status": request.status,
            "exit_code": request.exit_code,
        }),
    )
    .await?;
    Ok(json!({"ok": true}))
}

/// The envelope a peer sends.
///
/// `fingerprint` names the sender: the SHA-256 of the key that signed it. It is not the
/// sender's row identifier, because that identifier is this installation's name for the
/// peer and the peer cannot know it. A fingerprint is computable on both sides from the
/// keys pairing already exchanged.
#[derive(serde::Deserialize)]
struct FederationEnvelope {
    fingerprint: String,
    nonce: String,
    issued_at: i64,
    /// The signed body as a string, so the bytes verified are the bytes signed.
    body: String,
    signature: String,
}

/// The part of the body this installation dispatches on.
///
/// The rest of the body is parsed by the handler that needs it, so a kind that does not
/// exist cannot fail a parse that a real kind would pass.
#[derive(serde::Deserialize)]
struct FederationBody {
    kind: String,
}

async fn authenticate<A: Api>(
    state: &A,
    headers: &[&str],
    peer: SocketAddr,
    route: &str,
) -> std::result::Result<(String, Caller), Response> {
    let Some(token) = bearer_token(headers) else {
        refuse(state, route, peer).await;
        return Err(error_response(
            ApiErrorCode::InvalidApiKey,
            "the API key is missing",
        ));
    };
    match state.caller_for_token(&token).await {
        Ok(Some(caller)) => {
            if !state.allow_request(&caller.key_id) {
                refuse(state, route, peer).await;
                return Err(error_response(
                    ApiErrorCode::RateLimitExceeded,
                    "this API key is over its request limit; try again in a minute",
                ));
            }
            Ok((token, caller))
        }
        Ok(None) => {
            refuse(state, route, peer).await;
            Err(error_response(
                ApiErrorCode::InvalidApiKey,
                "the API key is not valid",
            ))
        }
        Err(error) => {
            tracing::error!(%error, "cannot check the API key");
            refuse(state, route, peer).await;
            Err(error_response(
                ApiErrorCode::Internal,
                "the API key check failed",
            ))
        }
    }
}

/// Authenticates one chat request, which a bearer key or a loopback peer may make.
///
/// A key is asked for first, so a wrong key from a local process is refused rather than quietly
/// upgraded to the owner. The second answer is the owner of this installation, and only when no
/// `Authorization` header was sent at all and the peer is loopback (ADR 0032). The returned string
/// is what the audit row records as the key hint, and the second value says which answer it was.
async fn authenticate_chat<A: Api>(
    state: &A,
    headers: &[&str],
    options: &Options,
    peer: SocketAddr,
) -> std::result::Result<(String, &'static str, Caller), Response> {
    if bearer_token(headers).is_some() {
        let (token, caller) = authenticate(state, headers, peer, CHAT_PATH).await?;
        return Ok((token_hint(&token), "key", caller));
    }
    if loopback_owner(headers, options, peer) {
        match state.caller_for_loopback().await {
            Ok(Some(caller)) => {
                if !state.allow_request(&caller.key_id) {
                    refuse(state, CHAT_PATH, peer).await;
                    return Err(error_response(
                        ApiErrorCode::RateLimitExceeded,
                        "this window is over its request limit; try again in a minute",
                    ));
                }
                return Ok((LOOPBACK_KEY_ID.to_owned(), "loopback", caller));
            }
            // A hub with no owner has nobody to attribute the request to, so the refusal is the one
            // a missing key always earned.
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "cannot read the owner for a loopback request");
                refuse(state, CHAT_PATH, peer).await;
                return Err(error_response(
                    ApiErrorCode::Internal,
                    "the owner could not be read",
                ));
            }
        }
    }
    refuse(state, CHAT_PATH, peer).await;
    Err(error_response(
        ApiErrorCode::InvalidApiKey,
        "the API key is missing",
    ))
}

/// Handles one model discovery request after the CORS decision.
///
/// The list holds one model. A path with another model name is not found.
async fn models<A: Api>(
    state: &A,
    method: &str,
    path: &str,
    headers: &[&str],
    peer: SocketAddr,
) -> Response {
    if method != "GET" {
        return method_not_allowed("use GET for the model list");
    }
    let user_id = match authenticate(state, headers, peer, path).await {
        Ok((_token, caller)) => caller.user_id,
        Err(response) => return response,
    };
    let created = now_seconds();
    let response = if path == MODELS_PATH {
        json_response(200, &ModelList::new(created))
    } else if path.strip_prefix(MODEL_PATH_PREFIX) == Some(MODEL_NAME) {
        json_response(200, &Model::aerie(created))
    } else {
        error_response(ApiErrorCode::ModelNotFound, "no such model")
    };
    record(
        state,
        Some(&user_id),
        "api.request",
        &json!({
            "route": path,
            "user_id": user_id,
            "status": response.status,
        }),
    )
    .await;
    response
}

/// Runs the work for one authenticated chat request.
async fn turn<A: Api>(state: &A, user_id: &str, project: Option<&str>, body: &[u8]) -> Response {
    if body.len() > MAX_BODY_BYTES {
        return too_large_response();
    }
    let request = match parse_request(body) {
        Ok(request) => request,
        Err(error) => return error_response(error.code(), error.message()),
    };
    let Some(prompt) = request.last_user_message() else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "the request has no user message",
        );
    };
    let prompt = prompt.trim().to_owned();
    if prompt.is_empty() {
        return error_response(ApiErrorCode::InvalidRequest, "the user message is empty");
    }

    // A routed turn does not know which model will answer until it has answered, so the reply
    // names the model that did rather than the one the hub is configured with.
    match state
        .ask_with_project(user_id, &prompt, requested_model(body).as_deref(), project)
        .await
    {
        Ok(answered) => {
            let Answered {
                reply,
                usage,
                model,
                collaboration,
            } = answered;
            if request.requests_tools()
                && let Some(response) = tool_reply(&model, &reply, state.pool()).await
            {
                return response;
            }
            if let Some(paused) = collaboration {
                // A paused turn is a normal completion with our own block naming the request it
                // waits on; the window resumes it by itself when the answer arrives.
                let mut body =
                    serde_json::to_value(completion(&model, reply, usage)).unwrap_or_default();
                body["aerie"] = serde_json::json!({ "collaboration": paused });
                return json_response(200, &body);
            }
            if request.stream {
                // A streamed reply carries no usage object: the OpenAI shape puts
                // usage in a final chunk only when the client asks for it, and
                // this hub does not read `stream_options`.
                stream_response(&model, reply)
            } else {
                json_response(200, &completion(&model, reply, usage))
            }
        }
        // A policy refusal says which models were excluded and why, and it is the caller's to act
        // on: reporting it as an internal failure would send them to the logs for a 403.
        Err(AerieError::PolicyDenied(message)) => {
            error_response(ApiErrorCode::PolicyDenied, message)
        }
        Err(error) => {
            tracing::error!(%error, "the chat turn failed");
            error_response(ApiErrorCode::Internal, "the chat turn failed")
        }
    }
}

/// Returns the key hint that an audit row keeps.
///
/// The hint is the first 12 characters of the token, the same rule that the key
/// row uses. It is not enough to use the key.
fn token_hint(token: &str) -> String {
    token.chars().take(API_KEY_HINT_CHARS).collect()
}

/// Appends one `api.refused` audit row for a caller that fails authentication.
///
/// The row holds the route and the peer address. It holds no key material.
async fn refuse<A: Api>(state: &A, route: &str, peer: SocketAddr) {
    record(
        state,
        None,
        "api.refused",
        &json!({
            "route": route,
            "peer": peer.to_string(),
        }),
    )
    .await;
}

/// Appends one API audit row when the state has a store.
///
/// A failed row write is a warning, because the reply is already decided.
async fn record<A: Api>(state: &A, actor_user_id: Option<&str>, action: &str, detail: &Value) {
    let Some(pool) = state.pool() else {
        return;
    };
    if let Err(error) = aerie_store::append_audit(pool, actor_user_id, None, action, detail).await {
        tracing::warn!(%error, %action, "cannot write the API audit row");
    }
}

/// Returns the header value for a name, when the request has it.
fn header_value<'a>(headers: &[&'a str], name: &str) -> Option<&'a str> {
    headers.iter().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case(name) {
            Some(value.trim())
        } else {
            None
        }
    })
}

/// Returns the bot a pass-through request names, when this peer is allowed to name one.
///
/// ADR 0044: [`BOT_HEADER`] is honoured only from loopback. The peer's address is passed in so the
/// decision is one function rather than a condition a later caller can forget: a remote peer that
/// sends the header gets `None`, and the request goes through `tools_turn` as no bot at all, which
/// falls back to plain pass-through. A listener bound off the loopback interface with
/// `--pass-through` therefore cannot be driven as an arbitrary bot by any key.
fn named_bot(headers: &[&str], local: bool) -> Option<String> {
    if !local {
        return None;
    }
    header_value(headers, BOT_HEADER)
        .filter(|bot| !bot.is_empty())
        .map(str::to_owned)
}

/// Returns the stored conversation a turn belongs to, when this peer may name one.
///
/// The same loopback rule as [`named_bot`]: the window on this machine keeps the conversation, and a
/// remote request has no session that could make its identifier trustworthy.
fn named_conversation(headers: &[&str], local: bool) -> Option<String> {
    if !local {
        return None;
    }
    header_value(headers, CONVERSATION_HEADER)
        .filter(|conversation| !conversation.is_empty())
        .map(str::to_owned)
}

/// Returns the task a turn belongs to, when this peer may name one.
///
/// The same loopback rule as [`named_bot`]: a task scope narrows the accounts that work may use.
fn named_task(headers: &[&str], local: bool) -> Option<String> {
    if !local {
        return None;
    }
    header_value(headers, TASK_HEADER)
        .filter(|task| !task.is_empty())
        .map(str::to_owned)
}

/// Returns the request origin when the operator allows it.
///
/// The reply never names a wildcard. A wildcard would let any page on the
/// machine spend the operator's key, so the origin must be on the list.
fn allowed_origin<'a>(origin: Option<&'a str>, allowed: &[String]) -> Option<&'a str> {
    let origin = origin?;
    if origin.contains(['\r', '\n']) {
        return None;
    }
    allowed
        .iter()
        .any(|candidate| candidate.as_str() == origin)
        .then_some(origin)
}

/// Builds the reply to a CORS preflight request.
fn preflight(origin: Option<&str>) -> Response {
    let mut response = Response {
        status: 204,
        content_type: "text/plain",
        body: Vec::new(),
        headers: Vec::new(),
        events: None,
        stream: None,
    };
    if let Some(origin) = origin {
        response
            .headers
            .push(("Access-Control-Allow-Origin", origin.to_owned()));
    }
    response.headers.push((
        "Access-Control-Allow-Headers",
        CORS_ALLOW_HEADERS.to_owned(),
    ));
    response.headers.push((
        "Access-Control-Allow-Methods",
        CORS_ALLOW_METHODS.to_owned(),
    ));
    response
        .headers
        .push(("Access-Control-Max-Age", CORS_MAX_AGE.to_owned()));
    response
}

/// Serves a file from the UI directory, or the single-page fallback.
///
/// The request path is decoded and joined to the canonical UI directory. The
/// result is canonical again, so a symbolic link or a `..` segment cannot
/// escape the directory. A path that resolves outside the directory is
/// refused.
async fn serve_static(path: &str, options: &Options) -> Response {
    let Some(root) = options.ui_dir.as_deref() else {
        return error_response(ApiErrorCode::NotFound, "no such path");
    };
    let relative = path.trim_start_matches('/');
    let relative = if relative.is_empty() {
        "index.html"
    } else {
        relative
    };
    let Some(decoded) = percent_decode(relative) else {
        return error_response(ApiErrorCode::InvalidRequest, "the path is not valid");
    };
    let candidate = root.join(&decoded);
    let found = match tokio::fs::canonicalize(&candidate).await {
        Ok(found) if found.starts_with(root) => found,
        Ok(_) => {
            return error_response(
                ApiErrorCode::PolicyDenied,
                "the path is outside the user interface",
            );
        }
        Err(_) if relative.starts_with("assets/") => {
            return error_response(ApiErrorCode::NotFound, "no such asset");
        }
        // The Vue router owns the client routes, so any other path gets the
        // application shell and the router resolves it.
        Err(_) => root.join("index.html"),
    };
    match tokio::fs::read(&found).await {
        Ok(body) => Response {
            status: 200,
            content_type: content_type(&found),
            body,
            headers: Vec::new(),
            events: None,
            stream: None,
        },
        Err(_) => error_response(ApiErrorCode::NotFound, "no such file"),
    }
}

/// Decodes the percent escapes in a request path.
///
/// Returns `None` for an escape that is not a byte in UTF-8.
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = input.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Returns the content type for a file path.
fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// Splits the request line into the method and the target.
fn request_line(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    Some((method, target))
}

/// Returns the bearer token from the request head.
fn bearer_token(headers: &[&str]) -> Option<String> {
    headers.iter().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("authorization") {
            return None;
        }
        value
            .trim()
            .strip_prefix("Bearer ")
            .or_else(|| value.trim().strip_prefix("bearer "))
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
    })
}

/// The largest number of characters in one streamed chunk.
const STREAM_CHUNK_CHARS: usize = 200;

/// The payload that ends a stream.
const STREAM_END: &str = "[DONE]";

/// Returns the current Unix time in seconds.
fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Returns the identifier and the creation time for one reply.
fn reply_identity() -> (String, i64) {
    let count = REPLY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let created = now_seconds();
    (format!("chatcmpl-{created}-{count}"), created)
}

/// Builds one completion with a unique identifier.
fn completion(model: &str, reply: String, usage: aerie_llm::TokenUsage) -> ChatCompletion {
    let (id, created) = reply_identity();
    ChatCompletion::new(id, model, created, reply).with_usage(crate::api::usage(usage))
}

/// Converts the client's usage into the OpenAI shape.
fn usage(usage: aerie_llm::TokenUsage) -> aerie_openai_api::Usage {
    aerie_openai_api::Usage::new(usage.input_tokens, usage.output_tokens)
}

/// Where one pass-through request goes, and as which model.
struct Destination {
    /// The provider's base URL.
    base_url: String,
    /// The key to send. It is the configured provider's or the routed row's, never the client's.
    key: String,
    /// The pool key that supplied the credential, when one did.
    key_id: Option<String>,
    /// The reserved rolling-minute slot that this turn completes, when a pool key was used.
    call_id: Option<String>,
    /// The model the provider is asked for, or `None` to send the client's own choice.
    ///
    /// It is `Some` only for `auto`, where the hub chose and the client's word is not a model name.
    /// A named model is forwarded unchanged: the provider is the authority on which model names
    /// exist, and a hub that rewrote one would answer with a different model under a name the client
    /// did not ask for.
    model: Option<String>,
    /// The clamped level to write into the forwarded body, or `None` to leave the body as it is.
    reasoning_effort: Option<String>,
    /// The shape the destination reads the level in, so the rewrite keeps ADR 0066's dialect.
    reasoning_dialect: aerie_llm::ReasoningDialect,
}

/// Returns the destination a pass-through request goes to, or the refusal.
///
/// `auto` routes, and the model it chose is written into the body because `auto` is an instruction
/// and not a model name. Anything else is the configured provider with the body as the client sent
/// it: ADR 0013 says the client selects no provider, and it says nothing about the model the
/// provider is asked for, so the provider remains the authority on its own model names.
async fn destination<A: Api>(
    state: &A,
    caller: &Caller,
    body: &[u8],
    local: bool,
    pin_header: Option<&str>,
    skip: &[String],
) -> std::result::Result<Destination, Response> {
    let requested = requested_model(body);
    // `auto` asks the hub to choose. A model named in the `x-aerie-model` header asks for that model
    // on this call, and is honoured only from the machine the hub runs on: it is the window's own
    // picker, where the person choosing is the person paying. The grants, the residency requirement,
    // and the budget still decide whether it may answer. A model in the body selects no destination
    // (ADR 0013), whatever machine it came from.
    let local_choice = local
        .then_some(pin_header)
        .flatten()
        .filter(|model| !model.is_empty() && *model != crate::route::AUTO);
    if requested.as_deref() == Some(crate::route::AUTO) || local_choice.is_some() {
        let prompt = last_user_content(body).unwrap_or_default();
        return match state
            .routed_forward_pinned(&caller.user_id, &prompt, local_choice, skip)
            .await
        {
            Ok(routed) => Ok(Destination {
                base_url: routed.config.base_url.clone(),
                key: routed.config.api_key.expose().to_owned(),
                key_id: routed.key_id.clone(),
                call_id: routed.call_id.clone(),
                model: Some(routed.config.model.clone()),
                reasoning_effort: routed.config.reasoning_effort.clone(),
                reasoning_dialect: routed.config.reasoning_dialect,
            }),
            Err(AerieError::PolicyDenied(message)) => {
                Err(error_response(ApiErrorCode::PolicyDenied, message))
            }
            Err(error) => Err(error_response(ApiErrorCode::Internal, error.message())),
        };
    }
    match state.provider_forward() {
        Some((base_url, key)) => {
            let mut reasoning_effort = None;
            let mut reasoning_dialect = aerie_llm::ReasoningDialect::OpenAi;
            if let Some(pool) = state.pool()
                && let Ok(Some(row)) = aerie_store::providers::by_base_url(pool, base_url).await
            {
                reasoning_dialect = crate::provider_config::client_dialect(row.reasoning);
                let model = requested_model(body).or_else(|| row.models.first().cloned());
                if let Some(model) = model {
                    let tools = serde_json::from_slice::<serde_json::Value>(body)
                        .ok()
                        .and_then(|value| value.get("tools").cloned())
                        .and_then(|tools| tools.as_array().map(|tools| !tools.is_empty()))
                        .unwrap_or(false);
                    reasoning_effort = crate::reasoning::resolve(
                        pool,
                        &row.id,
                        &model,
                        requested_reasoning(body).as_deref(),
                        tools,
                    )
                    .await
                    .ok()
                    .flatten();
                }
            }
            Ok(Destination {
                base_url: base_url.to_owned(),
                key: key.to_owned(),
                key_id: None,
                call_id: None,
                model: None,
                reasoning_effort,
                reasoning_dialect,
            })
        }
        None => Err(error_response(
            ApiErrorCode::Internal,
            "this hub has no model provider, so it cannot pass a request through",
        )),
    }
}

/// Returns the text of the last user message in a body, or `None`.
///
/// The router estimates a call from its prompt, so a pass-through request has to be read far enough
/// to find one. A body that does not parse gives `None`, and the estimate is then the size of an
/// empty prompt rather than a refusal: the provider judges the body, not the hub.
fn last_user_content(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let messages = value.get("messages")?.as_array()?;
    messages
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(|role| role.as_str()) == Some("user"))
        .and_then(|message| message.get("content").and_then(|content| content.as_str()))
        .map(str::to_owned)
}

/// Returns the reasoning level a pass-through body asks for, in either documented shape.
///
/// OpenAI-compatible clients send a top-level `reasoning_effort`; OpenRouter clients send
/// `{"reasoning":{"effort":...}}`. An absent or empty value is `None`, which lets the model's record
/// supply its default.
fn requested_reasoning(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let text = value
        .get("reasoning_effort")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .get("reasoning")
                .and_then(|reasoning| reasoning.get("effort"))
                .and_then(serde_json::Value::as_str)
        })?
        .trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Returns a body whose model is the one the destination serves.
///
/// A body that is not a JSON object is sent as it is: the hub has nothing to correct, and the
/// provider's own complaint is the better message.
fn set_model(body: &[u8], model: &str) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.to_vec();
    };
    if !value.is_object() {
        return body.to_vec();
    }
    value["model"] = serde_json::Value::String(model.to_owned());
    serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
}

/// Returns a body whose reasoning level is the clamped one, in the destination's own shape.
///
/// An `omitted` dialect sends no key, so the body stays exactly as the client wrote it. The level
/// replaces a level the client asked for, because the provider would refuse the one it does not
/// support and Aerie has already decided what to send.
fn set_reasoning(body: &[u8], level: &str, dialect: aerie_llm::ReasoningDialect) -> Vec<u8> {
    if dialect == aerie_llm::ReasoningDialect::Omitted {
        return body.to_vec();
    }
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return body.to_vec();
    };
    if !value.is_object() {
        return body.to_vec();
    }
    match dialect {
        aerie_llm::ReasoningDialect::OpenAi => {
            value["reasoning_effort"] = serde_json::Value::String(level.to_owned());
        }
        aerie_llm::ReasoningDialect::OpenRouter => {
            value["reasoning"] = serde_json::json!({ "effort": level });
        }
        aerie_llm::ReasoningDialect::Omitted => return body.to_vec(),
    }
    serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
}

/// Forwards one chat request to its destination and returns the answer.
///
/// The body goes as the client sent it, except when the destination names a model: that happens only
/// for `auto`, where the hub chose and the client's word was an instruction. The hub's chosen key is
/// the only credential the provider sees, and the client's key is never forwarded.
///
/// A client that asked for `stream: true` receives the provider's bytes as they arrive, so the first
/// token reaches the client when the provider made it. Every other request is buffered and answered
/// at once.
async fn forward<A: Api>(
    state: &A,
    destination: &Destination,
    body: &[u8],
    actor: Option<&str>,
) -> Response {
    let url = format!(
        "{}/chat/completions",
        destination.base_url.trim_end_matches('/')
    );
    // The **value** of the header, because the sender writes `name: value`. This used to carry the
    // name too, so the wire said `Authorization: Authorization: Bearer …` and every pass-through
    // request was refused by the provider with "Missing or invalid Authorization header".
    let authorization = format!("Bearer {}", destination.key);
    let chosen = destination
        .model
        .as_deref()
        .map(|model| set_model(body, model));
    let body = chosen.as_deref().unwrap_or(body);
    let clamped = destination
        .reasoning_effort
        .as_deref()
        .map(|level| set_reasoning(body, level, destination.reasoning_dialect));
    let body = clamped.as_deref().unwrap_or(body);
    // The answer's content type follows the request: a client that asked to stream
    // gets the provider's event stream back with the type that says so, even though
    // this build buffers it.
    let streaming = std::str::from_utf8(body)
        .map(|text| text.contains("\"stream\":true"))
        .unwrap_or(false);
    if streaming {
        return forward_stream(&url, &authorization, body).await;
    }
    // The window's plain chat turn has no tool loop when no machine is connected. It still gets
    // real streaming through the existing client when the hub keeps a trace: the provider is asked
    // for SSE, each content delta is written to the trace, and the client still receives the same
    // JSON completion. A provider that ignores the stream flag answers plain JSON and emits no
    // deltas, so nothing is invented.
    if let (Some(actor), Some(trace)) = (actor, state.trace())
        && let Some((config, messages, model)) = simple_trace_request(destination, body)
    {
        return forward_traced(trace, state.cancels(), actor, &config, &messages, &model).await;
    }
    match crate::poll::post_raw(&url, &[("Authorization", &authorization)], body).await {
        Ok((status, answer)) => Response {
            status,
            content_type: "application/json",
            body: answer,
            headers: Vec::new(),
            events: None,
            stream: None,
        },
        Err(error) => {
            tracing::warn!(%error, "a pass-through request failed");
            error_response(ApiErrorCode::Internal, "the provider could not be reached")
        }
    }
}

/// Builds the provider configuration for a simple window chat when the body can be represented
/// without dropping any client fields.
///
/// Only the desktop's plain `model` + `messages` shape takes this path. A pass-through client that
/// sends extra parameters such as temperature or tools keeps the raw byte-for-byte forward, so this
/// streaming slice changes no existing pass-through contract.
fn simple_trace_request(
    destination: &Destination,
    body: &[u8],
) -> Option<(aerie_llm::Config, Vec<aerie_llm::ChatMessage>, String)> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let object = value.as_object()?;
    if object.keys().any(|key| key != "model" && key != "messages") {
        return None;
    }
    let model = destination
        .model
        .clone()
        .or_else(|| requested_model(body))
        .filter(|model| !model.is_empty() && model != crate::route::AUTO)?;
    let messages = messages_of(body)?;
    let config = aerie_llm::Config {
        base_url: destination.base_url.clone(),
        api_key: aerie_llm::SecretKey::new(destination.key.clone()),
        model: model.clone(),
        reasoning_effort: destination.reasoning_effort.clone(),
        reasoning_dialect: destination.reasoning_dialect,
        tools: Vec::new(),
        headers: Vec::new(),
    };
    config.validate().ok()?;
    Some((config, messages, model))
}

/// Runs one simple, non-tool window turn through the streaming provider client and records its
/// live events in the trace.
async fn forward_traced(
    trace: &crate::trace::TraceLog,
    cancels: Option<&crate::cancel::Cancels>,
    actor: &str,
    config: &aerie_llm::Config,
    messages: &[aerie_llm::ChatMessage],
    model: &str,
) -> Response {
    let run = trace.start_run(actor);
    let cancel = cancels.map(|_| crate::cancel::Cancel::new());
    if let (Some(cancels), Some(cancel)) = (cancels, cancel.as_ref()) {
        cancels.register(&run, cancel.clone());
    }
    trace.model_asked(&run, actor);
    let mut on_delta = |delta: &str| trace.model_delta(&run, actor, delta);
    let result = match cancel.as_ref() {
        Some(cancel) => {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(AerieError::Cancelled(
                    "the turn was stopped while the model was answering".to_owned(),
                )),
                result = aerie_llm::client::complete_streaming(
                    config,
                    messages,
                    &mut on_delta,
                ) => result,
            }
        }
        None => aerie_llm::client::complete_streaming(config, messages, &mut on_delta).await,
    };
    if let (Some(cancels), Some(_)) = (cancels, cancel.as_ref()) {
        cancels.finish(&run);
    }
    match result {
        Ok((reply, usage)) => {
            trace.finish_run(&run, actor);
            json_response(200, &completion(model, reply, usage))
        }
        Err(error) if crate::cancel::is_cancelled(&error) => {
            trace.cancel_run(&run, actor);
            error_response(ApiErrorCode::Cancelled, error.message())
        }
        Err(error) => {
            trace.fail_run(&run, actor);
            provider_failure_response(&error)
        }
    }
}

/// Maps a provider client failure to the API error shape while keeping a status the key pool can
/// recognise for quarantine and retry.
fn provider_failure_response(error: &AerieError) -> Response {
    let message = error.message();
    match aerie_llm::http_status(error) {
        Some(401) => error_response(ApiErrorCode::InvalidApiKey, message),
        Some(403) => error_response(ApiErrorCode::PolicyDenied, message),
        Some(404) => error_response(ApiErrorCode::NotFound, message),
        Some(413) => error_response(ApiErrorCode::PayloadTooLarge, message),
        Some(429) => error_response(ApiErrorCode::RateLimitExceeded, message),
        Some(status) if (400..500).contains(&status) => {
            error_response(ApiErrorCode::InvalidRequest, message)
        }
        _ => error_response(ApiErrorCode::Internal, message),
    }
}

/// Forwards one streaming chat request and returns a reply that carries its pieces.
///
/// The status is waited for, because a client cannot be told a body is coming before
/// the provider has said what it is. The bytes are not: the sender task writes each
/// read into the channel, and the writer puts each one on the wire.
async fn forward_stream(url: &str, authorization: &str, body: &[u8]) -> Response {
    let (status_tx, status_rx) = tokio::sync::oneshot::channel();
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel(STREAM_CHANNELS);
    let url = url.to_owned();
    let authorization = authorization.to_owned();
    let request = body.to_vec();
    tokio::spawn(async move {
        let headers = [("Authorization", authorization.as_str())];
        if let Err(error) =
            crate::poll::stream_post(&url, &headers, &request, status_tx, chunk_tx).await
        {
            tracing::warn!(%error, "a streaming pass-through failed");
        }
    });
    match tokio::time::timeout(crate::poll::TIMEOUT, status_rx).await {
        Ok(Ok(status)) => Response {
            status,
            content_type: "text/event-stream",
            body: Vec::new(),
            headers: vec![
                ("Cache-Control", "no-cache".to_owned()),
                ("X-Accel-Buffering", "no".to_owned()),
            ],
            events: None,
            stream: Some(chunk_rx),
        },
        Ok(Err(_)) | Err(_) => {
            error_response(ApiErrorCode::Internal, "the provider could not be reached")
        }
    }
}

/// Builds the reply for one planner proposal, or `None` when the model reply
/// is not a proposal.
///
/// The call is a proposal, not an action. The hub never runs it here.
/// Execution stays on `aerie-hub plan --execute`, where a person confirms it.
/// A tool call from an API client is a proposal and not an action.
///
/// When the gate refuses the proposal, the reply holds one sentence of content
/// and no call, so a client is never handed a call that the hub would refuse.
async fn tool_reply(model: &str, reply: &str, pool: Option<&sqlx::AnyPool>) -> Option<Response> {
    let proposal = crate::planner::parse(reply).ok()?;
    let bundle = PolicyBundle::from_json(crate::cli::DEFAULT_POLICY_BUNDLE).ok()?;
    let capabilities = CapabilitySet::baseline();
    if let Err(error) = crate::planner::gate(&proposal, &bundle, &capabilities) {
        let reason = error.message().trim_end_matches('.');
        // An action that needs an approval is not a refusal: the client is told
        // where to watch for the decision, and it calls the tool again once there
        // is one. Anything else stays one sentence with no call.
        if let Some(pool) = pool
            && needs_approval(&proposal.argv, &bundle, &capabilities)
            && let Some(machine) = proposal.machine.as_deref()
        {
            match aerie_store::api_approvals::create(pool, machine, &proposal.argv).await {
                Ok(id) => {
                    return Some(json_response(
                        200,
                        &completion(
                            model,
                            format!(
                                "The owner has to approve this command. Poll GET /v1/approvals/{id} \
                                 until it reports approved, then call the tool again with the same \
                                 arguments. The request waits fifteen minutes."
                            ),
                            aerie_llm::TokenUsage::default(),
                        ),
                    ));
                }
                Err(error) => {
                    tracing::warn!(%error, "an approval request was not recorded");
                }
            }
        }
        return Some(json_response(
            200,
            &completion(
                model,
                format!("The hub refuses this tool call: {reason}."),
                aerie_llm::TokenUsage::default(),
            ),
        ));
    }
    let (id, created) = reply_identity();
    let count = REPLY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let arguments = json!({
        "argv": proposal.argv,
        "machine": proposal.machine,
        "reason": proposal.reason,
    });
    let call = ToolCall::new(
        format!("call-{created}-{count}"),
        "aerie_run",
        arguments.to_string(),
    );
    Some(json_response(
        200,
        &ChatCompletion::tool_calls(id, model, created, vec![call]),
    ))
}

/// Answers whether one approval request has been granted yet.
///
/// The states are `pending`, `approved`, and `expired`. `approved` means an
/// unspent grant exists for that exact machine and command, so the client may call
/// the tool again; it does not mean the command ran, because running it spends the
/// grant.
async fn approval<A: Api>(state: &A, id: &str, headers: &[&str], peer: SocketAddr) -> Response {
    if id.is_empty() || id.contains('/') {
        return error_response(ApiErrorCode::NotFound, "no such approval request");
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no API surface");
    };
    if let Err(response) = authenticate(state, headers, peer, APPROVAL_PATH_PREFIX).await {
        return response;
    }
    let found = match aerie_store::api_approvals::get(pool, id).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "an approval request could not be read");
            return error_response(ApiErrorCode::Internal, "the read failed");
        }
    };
    let Some(request) = found else {
        return error_response(ApiErrorCode::NotFound, "no such approval request");
    };
    let expired = request.expires_at <= aerie_core::now_unix();
    let granted = if expired {
        false
    } else {
        match aerie_store::approvals::find_unconsumed(
            pool,
            &request.machine_id,
            &request.action_hash,
        )
        .await
        {
            Ok(found) => found.is_some(),
            Err(_) => false,
        }
    };
    let state_text = if expired {
        "expired"
    } else if granted {
        "approved"
    } else {
        let _ = aerie_store::api_approvals::note_poll(pool, id).await;
        "pending"
    };
    json_response(
        200,
        &json!({
            "id": request.id,
            "state": state_text,
            "machine": request.machine_id,
            "argv": request.argv,
            "expires_at": request.expires_at,
        }),
    )
}

/// One request for a secret, as a caller sends it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRequestBody {
    /// The machine whose job needs the value.
    machine: String,
    /// The job that needs it.
    job: String,
    /// The `secret://` reference, or an empty string when only a purpose is known.
    #[serde(default)]
    reference: String,
    /// `fd`, `stdin`, or `file`.
    #[serde(default = "default_scope")]
    scope: String,
    /// The variable the child reads, for `fd` and `file`.
    #[serde(default)]
    field: String,
    /// Why the job needs it. Shown to the owner.
    purpose: String,
    /// The subtask whose process needs it, when the job carries one.
    #[serde(default)]
    subtask: Option<String>,
}

/// The scope a request gets when it names none.
///
/// A descriptor is the scope plan 7.21 prefers: it leaves the child's standard input alone and
/// puts nothing on disk. A caller that does not know what the program expects has a better
/// chance of being right with it than with a standard input the program may already use.
fn default_scope() -> String {
    "fd".to_owned()
}

/// Creates the lease for one secret request, or reports the one the job already has.
///
/// This is the route a caller uses when the model asks for a secret: the model proposes a tool
/// call, the client sends it here, and the answer is a lease identifier and a state. The value
/// never appears on this route in either direction — the owner types it on the command line, and
/// the agent receives it on its own session when the job runs.
async fn secret_request<A: Api>(
    state: &A,
    headers: &[&str],
    raw: &[u8],
    end: usize,
    peer: SocketAddr,
) -> Response {
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no API surface");
    };
    if let Err(response) = authenticate(state, headers, peer, SECRET_REQUEST_PATH).await {
        return response;
    }
    let Ok(body) = serde_json::from_slice::<SecretRequestBody>(&raw[end..]) else {
        return error_response(
            ApiErrorCode::InvalidRequest,
            "a secret request needs machine, job, purpose, and optionally reference, scope, field",
        );
    };
    // The machine and the job are checked before a person is asked, so a typo does not
    // become a prompt somebody has to refuse.
    let machine = match aerie_core::MachineId::parse(&body.machine) {
        Ok(machine) => machine.to_string(),
        Err(_) => {
            return error_response(
                ApiErrorCode::InvalidRequest,
                "the machine is not an identifier",
            );
        }
    };
    if aerie_store::jobs::machine_status(pool, &machine)
        .await
        .is_err()
    {
        return error_response(ApiErrorCode::NotFound, "no such machine");
    }
    match crate::secret_leases::accept(
        pool,
        &machine,
        &body.job,
        &body.reference,
        &body.scope,
        &body.field,
        &body.purpose,
        body.subtask.as_deref(),
    )
    .await
    {
        Ok(lease) => json_response(
            201,
            &json!({
                "lease": lease.id,
                "state": lease.state.as_str(),
                "machine": lease.machine_id,
                "job": lease.job_id,
                "subtask": lease.subtask_id,
                "scope": lease.scope.as_str(),
                "field": lease.field,
            }),
        ),
        Err(error) => {
            tracing::warn!(%error, "a secret request was refused");
            // A refusal is the caller's to fix: a scope this build has, a reference its
            // allowlist covers, and a purpose the owner can read.
            error_response(ApiErrorCode::InvalidRequest, error.to_string())
        }
    }
}

/// Reports the state of one secret request, and never the value.
async fn secret_state<A: Api>(state: &A, id: &str, headers: &[&str], peer: SocketAddr) -> Response {
    if id.is_empty() || id.contains('/') {
        return error_response(ApiErrorCode::NotFound, "no such secret request");
    }
    let Some(pool) = state.pool() else {
        return error_response(ApiErrorCode::NotFound, "this hub has no API surface");
    };
    if let Err(response) = authenticate(state, headers, peer, SECRET_LEASE_PATH_PREFIX).await {
        return response;
    }
    let found = match aerie_store::secret_leases::get(pool, id).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "a secret request could not be read");
            return error_response(ApiErrorCode::Internal, "the read failed");
        }
    };
    let Some(lease) = found else {
        return error_response(ApiErrorCode::NotFound, "no such secret request");
    };
    json_response(
        200,
        &json!({
            "lease": lease.id,
            "state": lease.state.as_str(),
            "machine": lease.machine_id,
            "job": lease.job_id,
            "subtask": lease.subtask_id,
            "reference": lease.reference,
            "scope": lease.scope.as_str(),
            "field": lease.field,
            "expires_at": lease.expires_at,
        }),
    )
}

/// Returns true when the gate refused the proposal because it needs an approval.
///
/// The classifier is the authority on the class, so the answer is the class and
/// not the text of the refusal.
fn needs_approval(argv: &[String], bundle: &PolicyBundle, capabilities: &CapabilitySet) -> bool {
    let engine = aerie_policy::PolicyEngine::new(bundle, capabilities);
    matches!(
        engine.classify(argv),
        Ok(aerie_policy::Classified::Class(risk)) if risk.always_needs_approval()
    )
}

/// Builds the event payloads for one complete reply.
///
/// The reply arrives whole from [`Api::ask`], so this is a truthful event
/// stream over a complete reply, not a fake token stream. Token streaming
/// lands when the provider client streams. One event holds at most
/// [`STREAM_CHUNK_CHARS`] characters and never splits a UTF-8 sequence.
fn stream_events(model: &str, reply: &str) -> std::result::Result<Vec<String>, serde_json::Error> {
    let (id, created) = reply_identity();
    let mut events = Vec::new();
    for piece in split_chars(reply, STREAM_CHUNK_CHARS) {
        let chunk = ChatCompletionChunk::content(id.clone(), model, created, piece.to_owned());
        events.push(serde_json::to_string(&chunk)?);
    }
    events.push(serde_json::to_string(&ChatCompletionChunk::finished(
        id, model, created,
    ))?);
    events.push(STREAM_END.to_owned());
    Ok(events)
}

/// Splits text into pieces of at most `limit` characters.
///
/// The split points are character boundaries, so no UTF-8 sequence is cut.
fn split_chars(text: &str, limit: usize) -> Vec<&str> {
    let limit = limit.max(1);
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut count = 0;
    for (index, _) in text.char_indices() {
        if count == limit {
            pieces.push(&text[start..index]);
            start = index;
            count = 0;
        }
        count += 1;
    }
    if start < text.len() {
        pieces.push(&text[start..]);
    }
    pieces
}

/// Builds a server-sent event reply for one complete reply.
fn stream_response(model: &str, reply: String) -> Response {
    match stream_events(model, &reply) {
        Ok(events) => Response {
            status: 200,
            content_type: "text/event-stream",
            body: Vec::new(),
            headers: vec![
                ("Cache-Control", "no-cache".to_owned()),
                ("Connection", "keep-alive".to_owned()),
                ("X-Accel-Buffering", "no".to_owned()),
            ],
            events: Some(events),
            stream: None,
        },
        Err(error) => {
            tracing::error!(%error, "cannot encode a stream chunk");
            error_response(ApiErrorCode::Internal, "the chat turn failed")
        }
    }
}

/// Builds a response for a refusal.
fn error_response(code: ApiErrorCode, message: impl Into<String>) -> Response {
    json_response(code.http_status(), &ApiError::new(code, message))
}

/// Builds the method refusal.
fn method_not_allowed(message: &str) -> Response {
    error_response(ApiErrorCode::MethodNotAllowed, message)
}

/// Builds the body refusal.
fn too_large_response() -> Response {
    error_response(
        RequestError::TooLarge.code(),
        RequestError::TooLarge.message(),
    )
}

/// Builds a JSON response.
fn json_response<T: serde::Serialize>(status: u16, value: &T) -> Response {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| {
        br#"{"error":{"message":"cannot encode the reply","type":"aerie_error","code":"internal"}}"#
            .to_vec()
    });
    Response {
        status,
        content_type: "application/json",
        body,
        headers: Vec::new(),
        events: None,
        stream: None,
    }
}

/// Writes one response and closes the connection.
async fn write_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    response: &mut Response,
) -> std::io::Result<()> {
    if let Some(events) = &response.events {
        return write_events(stream, response, events).await;
    }
    if let Some(mut chunks) = response.stream.take() {
        return write_chunks(stream, response, &mut chunks).await;
    }
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason(response.status),
        response.body.len()
    );
    if response.status != 204 {
        head.push_str("Content-Type: ");
        head.push_str(response.content_type);
        head.push_str("\r\n");
    }
    for (name, value) in &response.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&response.body).await?;
    stream.flush().await?;
    stream.shutdown().await
}

/// Writes one reply whose body arrives in pieces and closes the connection.
///
/// The head goes out before the first piece, so a client can read the events as the
/// provider makes them. A failed write means the client has gone away, which ends
/// the reply; the sender then sees its channel closed and stops reading.
async fn write_chunks<S: AsyncWrite + Unpin>(
    stream: &mut S,
    response: &Response,
    chunks: &mut tokio::sync::mpsc::Receiver<Vec<u8>>,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\n\
         Connection: close\r\n",
        response.status,
        reason(response.status),
        response.content_type
    );
    for (name, value) in &response.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await?;
    while let Some(chunk) = chunks.recv().await {
        if chunk.is_empty() {
            continue;
        }
        let size = format!("{:x}\r\n", chunk.len());
        if stream.write_all(size.as_bytes()).await.is_err() {
            return Ok(());
        }
        if stream.write_all(&chunk).await.is_err() || stream.write_all(b"\r\n").await.is_err() {
            return Ok(());
        }
        if stream.flush().await.is_err() {
            return Ok(());
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
    Ok(())
}

/// Writes one event stream and closes the connection.
///
/// A write failure means that the client closed the connection, so it ends
/// the response. The call then returns `Ok` and logs nothing.
async fn write_events<S: AsyncWrite + Unpin>(
    stream: &mut S,
    response: &Response,
    events: &[String],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\n",
        response.status,
        reason(response.status),
        response.content_type
    );
    for (name, value) in &response.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).await.is_err() {
        return Ok(());
    }
    for event in events {
        let line = format!("data: {event}\n\n");
        if stream.write_all(line.as_bytes()).await.is_err() {
            return Ok(());
        }
        if stream.flush().await.is_err() {
            return Ok(());
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}

/// Returns the reason phrase for a status.
const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::net::TcpStream;

    use aerie_openai_api::{CHUNK_OBJECT, MODEL_LIST_OBJECT, MODEL_OBJECT, MODEL_OWNER};

    use super::*;

    struct Fake {
        prompts: Mutex<Vec<(String, String)>>,
        reply: String,
        pool: Option<AnyPool>,
        endpoint: Option<FakeEndpoint>,
        /// The requests that this fake accepts per key before it refuses, or
        /// `None` for no limit.
        limit: Option<std::sync::atomic::AtomicUsize>,
        /// The usage that this fake reports for a reply.
        usage: aerie_llm::TokenUsage,
        /// The provider that a pass-through request goes to, when the test sets one.
        forward: Option<(String, String)>,
        /// The project a bound key would report, when the test sets one.
        project: Option<String>,
        /// True when this fake trusts a loopback peer as the owner (ADR 0032).
        loopback: bool,
        /// The live feed, when a test reads the window's trace route.
        trace: Option<crate::trace::TraceLog>,
        /// The stop registry, when a test calls the window's cancel route.
        cancels: Option<crate::cancel::Cancels>,
    }

    /// A provider endpoint on loopback that [`crate::provider::call`] can reach.
    struct FakeEndpoint {
        broker: crate::broker::Broker,
        base_url: String,
    }

    impl Fake {
        fn with_reply(reply: &str) -> Self {
            Self {
                prompts: Mutex::new(Vec::new()),
                reply: reply.to_owned(),
                pool: None,
                endpoint: None,
                limit: None,
                forward: None,
                usage: aerie_llm::TokenUsage::default(),
                project: None,
                loopback: false,
                trace: None,
                cancels: None,
            }
        }
    }

    /// Returns a peer address for a test that calls [`exchange`] directly.
    fn peer() -> SocketAddr {
        "127.0.0.1:1".parse().unwrap()
    }

    const GOOD_TOKEN: &str = "aerie-good-token-0123456789";
    const BAD_TOKEN: &str = "aerie-bad-token-9876543210";
    const PROMPT: &str = "prompt-secret-7c1";
    const AUDIT_BODY: &[u8] =
        br#"{"model":"ignored","messages":[{"role":"user","content":"prompt-secret-7c1"}]}"#;

    impl Api for Fake {
        fn provider_forward(&self) -> Option<(&str, &str)> {
            self.forward
                .as_ref()
                .map(|(base_url, key)| (base_url.as_str(), key.as_str()))
        }

        async fn caller_for_token(&self, token: &str) -> Result<Option<Caller>> {
            if token == GOOD_TOKEN || token == "test-token" {
                Ok(Some(Caller {
                    key_id: token.to_owned(),
                    user_id: "user-1".to_owned(),
                    // The fake holds no scope, so every test keeps the behaviour it
                    // had; a test that wants a scope builds one.
                    models: Vec::new(),
                    machines: Vec::new(),
                    project: self.project.clone(),
                    admin: false,
                }))
            } else {
                Ok(None)
            }
        }

        fn allow_request(&self, _key_id: &str) -> bool {
            let Some(limit) = &self.limit else {
                return true;
            };
            let previous = limit.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            previous < 2
        }

        async fn caller_for_loopback(&self) -> Result<Option<Caller>> {
            if !self.loopback {
                return Ok(None);
            }
            Ok(Some(Caller {
                key_id: format!("{LOOPBACK_KEY_ID}:owner-1"),
                user_id: "owner-1".to_owned(),
                models: Vec::new(),
                machines: Vec::new(),
                project: None,
                admin: false,
            }))
        }

        async fn ask(&self, user_id: &str, prompt: &str, _model: Option<&str>) -> Result<Answered> {
            self.prompts
                .lock()
                .unwrap()
                .push((user_id.to_owned(), prompt.to_owned()));
            let Some(endpoint) = &self.endpoint else {
                return Ok(Answered {
                    reply: self.reply.clone(),
                    usage: self.usage,
                    model: "test-model".to_owned(),
                    collaboration: None,
                });
            };
            let context = crate::provider::Context {
                broker: &endpoint.broker,
                key: crate::broker::InstanceKey::new("fake", "test"),
                pace: crate::broker::Pace::default(),
                gate: None,
                config: Config {
                    base_url: endpoint.base_url.clone(),
                    api_key: aerie_llm::SecretKey::new("provider-key-secret"),
                    model: "test-model".to_owned(),
                    reasoning_effort: None,
                    reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
                    tools: Vec::new(),
                    headers: Vec::new(),
                },
            };
            let messages = [aerie_llm::Message::User {
                content: prompt.to_owned(),
            }];
            let (reply, usage) = crate::provider::call_with_usage(&context, &messages).await?;
            Ok(Answered {
                reply,
                usage,
                model: "test-model".to_owned(),
                collaboration: None,
            })
        }

        fn cancels(&self) -> Option<&crate::cancel::Cancels> {
            self.cancels.as_ref()
        }

        fn model(&self) -> &str {
            "test-model"
        }

        async fn embed(&self, _user_id: &str, input: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(input
                .iter()
                .enumerate()
                .map(|(index, text)| vec![index as f32, text.len() as f32])
                .collect())
        }

        fn pool(&self) -> Option<&AnyPool> {
            self.pool.as_ref()
        }

        fn trace(&self) -> Option<&crate::trace::TraceLog> {
            self.trace.as_ref()
        }
    }

    async fn start() -> (SocketAddr, Arc<Fake>) {
        start_with(Options::default()).await
    }

    async fn start_with(options: Options) -> (SocketAddr, Arc<Fake>) {
        start_with_reply(options, "the reply").await
    }

    async fn start_with_reply(options: Options, reply: &str) -> (SocketAddr, Arc<Fake>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake::with_reply(reply));
        let options = Arc::new(canonical_options(options).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));
        (address, state)
    }

    async fn raw(address: SocketAddr, request: &str) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let end = head_end(&response).unwrap();
        let head = std::str::from_utf8(&response[..end]).unwrap().to_owned();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, head, response[end..].to_vec())
    }

    async fn send(address: SocketAddr, head: &str, body: &[u8]) -> (u16, serde_json::Value) {
        let mut request = head.as_bytes().to_vec();
        request.extend_from_slice(body);
        let request = String::from_utf8(request).unwrap();
        let (status, _, body) = raw(address, &request).await;
        (status, serde_json::from_slice(&body).unwrap())
    }

    /// Reads one request head and the body its `Content-Length` names.
    async fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        while let Ok(count) = stream.read(&mut chunk).await {
            if count == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..count]);
            if let Some(end) = head_end(&buffer) {
                let length = content_length(&buffer[..end]).unwrap_or(0);
                if buffer.len() >= end + length {
                    break;
                }
            }
        }
        buffer
    }

    /// Answers the next `replies.len()` connections with the replies, in order, recording each
    /// request as lower-case text.
    fn spawn_scripted_provider(
        provider: TcpListener,
        replies: Vec<String>,
        seen: Arc<Mutex<Vec<String>>>,
    ) {
        tokio::spawn(async move {
            for reply in replies {
                let Ok((mut stream, _)) = provider.accept().await else {
                    return;
                };
                let buffer = read_request(&mut stream).await;
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buffer).to_ascii_lowercase());
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });
    }

    /// Creates the store, provider, two pool keys, and the issued key a pass-through test needs.
    async fn two_key_credentials(
        dir: &std::path::Path,
        provider_address: SocketAddr,
        master_byte: u8,
    ) -> (aerie_store::Store, String, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let user = owner.user_id.to_string();
        let master = aerie_store::secret_store::MasterKey::from_bytes([master_byte; 32]);
        master.write_new(&dir.join("master.key")).unwrap();
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        let provider_id = aerie_store::providers::add(
            store.pool(),
            Some(&user),
            "laptop",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &format!("http://{provider_address}"),
            &sealer.seal("the-provider-key").unwrap(),
            &["llama".to_owned()],
        )
        .await
        .unwrap();
        for (label, secret) in [("one", "first-pool-key"), ("two", "second-pool-key")] {
            aerie_store::provider_keys::add(
                store.pool(),
                &provider_id,
                label,
                &sealer.seal(secret).unwrap(),
                0,
                0,
            )
            .await
            .unwrap();
        }
        let issued = aerie_store::api_keys::issue_with(store.pool(), &user, "window", false)
            .await
            .unwrap();
        (store, provider_id, issued.token)
    }

    /// A store with one team and one paired peer, and the key that peer signs with.
    async fn paired_peer() -> (aerie_store::Store, ed25519_dalek::SigningKey, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let peer = aerie_store::federation::pair(
            store.pool(),
            &team,
            "https://peer.example",
            &public,
            &actor,
        )
        .await
        .unwrap();
        (store, signing, peer.id)
    }

    /// Builds the envelope a peer would POST.
    ///
    /// The sender is named by the fingerprint of its own key, which is what a peer can
    /// compute without knowing anything this installation stored.
    fn envelope(
        signing: &ed25519_dalek::SigningKey,
        nonce: &str,
        issued_at: i64,
        body: &str,
    ) -> String {
        use ed25519_dalek::Signer as _;
        let signature = signing.sign(&aerie_store::federation::signed_bytes(
            nonce, issued_at, body,
        ));
        json!({
            "fingerprint": aerie_core::hash::sha256_hex(signing.verifying_key().as_bytes()),
            "nonce": nonce,
            "issued_at": issued_at,
            "body": body,
            "signature": aerie_core::hash::hex_encode(&signature.to_bytes()),
        })
        .to_string()
    }

    #[tokio::test]
    async fn a_signed_peer_message_is_answered_and_a_replay_is_refused() {
        let (store, signing, _peer) = paired_peer().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(state);
        let options = std::sync::Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(
            listener,
            std::sync::Arc::clone(&state),
            None,
            options,
        ));

        let now = aerie_core::now_unix();
        let body = envelope(&signing, "nonce-1", now, r#"{"kind":"ping"}"#);
        let request = head("POST", FEDERATION_PATH, None, body.len());
        let (status, answer) = send(address, &request, body.as_bytes()).await;
        assert_eq!(status, 200, "the signed ping was refused: {answer}");
        assert_eq!(answer["ok"], true);
        assert_eq!(
            answer["fingerprint"],
            aerie_core::hash::sha256_hex(signing.verifying_key().as_bytes())
        );

        // The same envelope again is a replay, and the answer says so.
        let request = head("POST", FEDERATION_PATH, None, body.len());
        let (status, answer) = send(address, &request, body.as_bytes()).await;
        assert_ne!(status, 200, "a replayed message was answered");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("replay"),
            "the refusal says something else: {answer}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_unsigned_message_and_an_unknown_kind_are_both_refused() {
        let (store, signing, _peer) = paired_peer().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(state);
        let options = std::sync::Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(
            listener,
            std::sync::Arc::clone(&state),
            None,
            options,
        ));

        // A body that is not a signed envelope at all.
        let junk = br#"{"hello":"world"}"#;
        let request = head("POST", FEDERATION_PATH, None, junk.len());
        let (status, _) = send(address, &request, junk).await;
        assert_ne!(status, 200, "an unsigned message was answered");

        // A signature by a key that was never paired.
        let impostor = ed25519_dalek::SigningKey::from_bytes(&[6u8; 32]);
        let now = aerie_core::now_unix();
        let forged = envelope(&impostor, "nonce-9", now, r#"{"kind":"ping"}"#);
        let request = head("POST", FEDERATION_PATH, None, forged.len());
        let (status, _) = send(address, &request, forged.as_bytes()).await;
        assert_ne!(status, 200, "a forged signature was answered");

        // A properly signed message whose kind nobody implements.
        let unknown = envelope(&signing, "nonce-10", now, r#"{"kind":"delete-everything"}"#);
        let request = head("POST", FEDERATION_PATH, None, unknown.len());
        let (status, answer) = send(address, &request, unknown.as_bytes()).await;
        assert_ne!(status, 200, "an unknown kind was answered");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("not a message kind"),
            "the refusal says something else: {answer}"
        );
        store.close().await;
    }

    /// Pairs this installation's own federation key as a peer of the listener, so the
    /// client can send a message to itself through the real socket.
    ///
    /// A self-send is not a shortcut around the protocol: the message is signed by the
    /// key, posted to the listener, verified by the listener against the row that pairing
    /// wrote, and answered. The only thing it does not exercise is a second machine.
    async fn pair_self(
        store: &aerie_store::Store,
        master: &aerie_store::secret_store::MasterKey,
        address: SocketAddr,
    ) -> (String, String) {
        let key = aerie_store::hub_keys::ensure_for(
            store.pool(),
            master,
            aerie_store::hub_keys::FEDERATION_ROLE,
        )
        .await
        .unwrap();
        let owner: String = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        let team: String = sqlx::query_scalar("SELECT id FROM teams LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        let endpoint = format!("http://127.0.0.1:{}", address.port());
        let peer =
            aerie_store::federation::pair(store.pool(), &team, &endpoint, &key.public_key, &owner)
                .await
                .unwrap();
        // The fingerprint the receiver looks the sender up by is the one the sender
        // computes from its own key.
        (peer.id, peer.fingerprint)
    }

    #[tokio::test]
    async fn the_client_signs_a_message_the_listener_verifies() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, fingerprint) = pair_self(&store, &master, address).await;
        let answer = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::ping_body(),
        )
        .await
        .unwrap();
        assert_eq!(
            answer.body["ok"], true,
            "the ping was refused: {:?}",
            answer.body
        );
        // The listener names the sender by the fingerprint of the key that signed it,
        // which is the value the sender computed and nothing it had to be told.
        assert_eq!(answer.body["fingerprint"], json!(fingerprint));
        store.close().await;
    }

    #[tokio::test]
    async fn a_status_from_the_client_is_the_same_counts_a_peer_sees() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        let answer = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::status_body(),
        )
        .await
        .unwrap();
        assert_eq!(answer.body["machines"], 1);
        assert_eq!(answer.body["jobs_open"], 0);
        assert!(
            !answer.body.to_string().contains("machine-1"),
            "the status leaked a machine identifier: {:?}",
            answer.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_delegation_through_the_client_is_recorded_on_both_sides() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        let argv = vec!["uname".to_owned(), "-a".to_owned()];
        let body = crate::federation::run_body("machine-1", "/tmp", &argv, "origin-1").unwrap();
        let answer = crate::federation::send(store.pool(), &master, &peer, &body)
            .await
            .unwrap();
        let remote = answer.body["job"].as_str().unwrap_or_default().to_owned();
        assert!(
            !remote.is_empty(),
            "the delegation was refused: {:?}",
            answer.body
        );
        // This side records what it asked, and the peer's identifier for it.
        let outbound = aerie_store::federation::record_outbound(
            store.pool(),
            &peer,
            "origin-1",
            "job.run",
            &body,
            &answer.body,
        )
        .await
        .unwrap();
        assert!(
            outbound.accepted,
            "the answer was not read as an acceptance"
        );
        assert_eq!(outbound.remote_job.as_deref(), Some(remote.as_str()));
        let recorded = aerie_store::federation::outbound(store.pool(), &peer)
            .await
            .unwrap();
        assert_eq!(recorded.len(), 1, "the request was not recorded once");
        // The peer's side is real: the job exists, queued, on the machine that was named.
        let machine_id: String = sqlx::query_scalar("SELECT machine_id FROM jobs WHERE id = $1")
            .bind(&remote)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(machine_id, "machine-1");
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_delegation_is_a_row_and_not_an_error() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        // `pip install` is R2 here, so the peer refuses it.
        let argv = vec![
            "pip".to_owned(),
            "install".to_owned(),
            "requests".to_owned(),
        ];
        let body = crate::federation::run_body("machine-1", "/tmp", &argv, "origin-2").unwrap();
        let answer = crate::federation::send(store.pool(), &master, &peer, &body)
            .await
            .unwrap();
        assert!(
            answer.body.get("refused").is_some(),
            "the delegation was not refused: {:?}",
            answer.body
        );
        let outbound = aerie_store::federation::record_outbound(
            store.pool(),
            &peer,
            "origin-2",
            "job.run",
            &body,
            &answer.body,
        )
        .await
        .unwrap();
        assert!(!outbound.accepted);
        assert!(
            outbound
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("needs an approval issued by this installation"),
            "the refusal lost its sentence: {:?}",
            outbound.detail
        );
        // A refusal that named no job left no job here.
        let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(jobs, 0, "a refused delegation queued a job anyway");
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_peer_is_never_sent_to() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        aerie_store::federation::revoke(store.pool(), &peer)
            .await
            .unwrap();
        let refused = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::ping_body(),
        )
        .await;
        let error = refused.expect_err("a message was sent to a revoked peer");
        assert!(
            error.message().contains("revoked"),
            "the refusal says something else: {}",
            error.message()
        );
        store.close().await;
    }

    /// Asks the peer to run one command and returns the peer's job identifier.
    async fn delegate_once(
        store: &aerie_store::Store,
        master: &aerie_store::secret_store::MasterKey,
        peer: &str,
    ) -> String {
        let argv = vec!["uname".to_owned(), "-a".to_owned()];
        let body = crate::federation::run_body("machine-1", "/tmp", &argv, "origin-1").unwrap();
        let answer = crate::federation::send(store.pool(), master, peer, &body)
            .await
            .unwrap();
        let remote = answer.body["job"].as_str().unwrap_or_default().to_owned();
        assert!(
            !remote.is_empty(),
            "the delegation was refused: {:?}",
            answer.body
        );
        aerie_store::federation::record_outbound(
            store.pool(),
            peer,
            "origin-1",
            "job.run",
            &body,
            &answer.body,
        )
        .await
        .unwrap();
        remote
    }

    #[tokio::test]
    async fn a_peer_reports_what_a_delegated_job_did() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        let remote = delegate_once(&store, &master, &peer).await;

        let body = crate::federation::result_body(&crate::federation::Outcome {
            origin_job: "origin-1",
            remote_job: &remote,
            status: "exited",
            exit_code: Some(0),
            signal: None,
            reason: None,
            output_tail: "Linux host 6.1\n",
            truncated: false,
        })
        .unwrap();
        let answer = crate::federation::send(store.pool(), &master, &peer, &body)
            .await
            .unwrap();
        assert_eq!(
            answer.body["ok"], true,
            "the result was refused: {:?}",
            answer.body
        );

        let rows = aerie_store::federation::results(store.pool(), &peer)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the answer was not recorded: {rows:?}");
        assert_eq!(rows[0].origin_job, "origin-1");
        assert_eq!(rows[0].remote_job.as_deref(), Some(remote.as_str()));
        assert_eq!(rows[0].status, "exited");
        assert_eq!(rows[0].exit_code, Some(0));
        assert_eq!(rows[0].output_tail, "Linux host 6.1\n");

        // A second answer to the same question arrived, and a job ends once.
        let again = crate::federation::send(store.pool(), &master, &peer, &body)
            .await
            .unwrap();
        assert!(
            again.body["refused"]
                .as_str()
                .unwrap_or_default()
                .contains("already has a result"),
            "the second answer was not refused: {:?}",
            again.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_result_that_answers_nothing_and_one_that_is_too_long_are_both_refused() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        let _remote = delegate_once(&store, &master, &peer).await;

        // A job identifier this installation never asked about.
        let stray = crate::federation::result_body(&crate::federation::Outcome {
            origin_job: "origin-1",
            remote_job: "a-job-nobody-asked-for",
            status: "exited",
            exit_code: Some(0),
            signal: None,
            reason: None,
            output_tail: "",
            truncated: false,
        })
        .unwrap();
        let answer = crate::federation::send(store.pool(), &master, &peer, &stray)
            .await
            .unwrap();
        assert!(
            answer.body["refused"]
                .as_str()
                .unwrap_or_default()
                .contains("answers"),
            "an unasked-for result was not refused: {:?}",
            answer.body
        );

        // A tail above the receiver's cap. The sender cuts at half of it, so this is built by
        // hand: the point is that the receiver decides, not the sender.
        let long = "x".repeat(MAX_RESULT_TAIL + 1);
        let oversized = json!({
            "kind": "job.result",
            "origin_job": "origin-1",
            "remote_job": "remote-anything",
            "status": "exited",
            "output_tail": long,
        })
        .to_string();
        let answer = crate::federation::send(store.pool(), &master, &peer, &oversized)
            .await
            .unwrap();
        assert!(
            answer.body["refused"]
                .as_str()
                .unwrap_or_default()
                .contains("limit is"),
            "an oversized answer was not refused: {:?}",
            answer.body
        );

        // A status a job cannot end in.
        let nonsense = json!({
            "kind": "job.result",
            "origin_job": "origin-1",
            "remote_job": "remote-anything",
            "status": "probably-fine",
        })
        .to_string();
        let answer = crate::federation::send(store.pool(), &master, &peer, &nonsense)
            .await
            .unwrap();
        assert!(
            answer.body["refused"]
                .as_str()
                .unwrap_or_default()
                .contains("not a status a job can end in"),
            "a nonsense status was not refused: {:?}",
            answer.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_that_was_delegated_in_answers_the_installation_that_asked() {
        let (store, _signing, address) = federation_listener().await;
        // The answer is signed by the hub's own key, and `announce` reads that key from the
        // data directory, so the master key has to live in a file the way it does in a real
        // installation.
        let dir = tempfile::tempdir().unwrap();
        let master =
            aerie_store::secret_store::MasterKey::load_or_create(&dir.path().join("master.key"))
                .unwrap();
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;

        // The job this installation is about to run on the peer's behalf.
        let job_id = uuid::Uuid::new_v4().to_string();
        let argv = vec!["uname".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: "machine-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &job_id,
        )
        .await
        .unwrap();
        aerie_store::federation::record_delegation(
            store.pool(),
            &job_id,
            Some(&peer),
            &_fingerprint,
            "origin-1",
        )
        .await
        .unwrap();
        // The asking side's own record of the request, which is what an answer is matched to.
        aerie_store::federation::record_outbound(
            store.pool(),
            &peer,
            "origin-1",
            "job.run",
            "{}",
            &json!({"job": job_id}),
        )
        .await
        .unwrap();

        crate::federation::announce(
            store.pool(),
            dir.path(),
            &job_id,
            "exited",
            Some(0),
            None,
            None,
        )
        .await;

        // The answer is sent from a task, so the test waits for the row rather than for a
        // delay it guessed.
        let mut rows = Vec::new();
        for _ in 0..100 {
            rows = aerie_store::federation::results(store.pool(), &peer)
                .await
                .unwrap();
            if !rows.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(rows.len(), 1, "the answer to the delegation never arrived");
        assert_eq!(rows[0].origin_job, "origin-1");
        assert_eq!(rows[0].remote_job.as_deref(), Some(job_id.as_str()));
        assert_eq!(rows[0].status, "exited");
        assert_eq!(rows[0].exit_code, Some(0));
        // The job printed nothing, because nothing ran it, and an empty answer is a fact.
        assert_eq!(rows[0].output_tail, "");
        store.close().await;
    }

    /// A port that nothing is listening on, taken and given up.
    fn dead_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn an_answer_that_could_not_be_delivered_is_sent_by_the_retry() {
        let (store, _signing, address) = federation_listener().await;
        let dir = tempfile::tempdir().unwrap();
        let master =
            aerie_store::secret_store::MasterKey::load_or_create(&dir.path().join("master.key"))
                .unwrap();
        let (peer, fingerprint) = pair_self(&store, &master, address).await;

        let job_id = uuid::Uuid::new_v4().to_string();
        let argv = vec!["uname".to_owned()];
        aerie_store::jobs::create_job(
            store.pool(),
            &aerie_store::jobs::NewJob {
                machine_id: "machine-1",
                conversation_id: None,
                argv: &argv,
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
                container: None,
                secrets_json: "[]",
            },
            &job_id,
        )
        .await
        .unwrap();
        // The reason lives on the job row, which is what the retry reads: an answer describes
        // what happened rather than what a hub remembers of it.
        aerie_store::jobs::set_failure_reason(store.pool(), &job_id, "the program exited 3")
            .await
            .unwrap();
        aerie_store::jobs::finish_job(
            store.pool(),
            &job_id,
            aerie_store::jobs::JobStatus::Failed,
            Some(3),
            None,
        )
        .await
        .unwrap();
        aerie_store::federation::record_delegation(
            store.pool(),
            &job_id,
            Some(&peer),
            &fingerprint,
            "origin-1",
        )
        .await
        .unwrap();
        aerie_store::federation::record_outbound(
            store.pool(),
            &peer,
            "origin-1",
            "job.run",
            "{}",
            &json!({"job": job_id}),
        )
        .await
        .unwrap();

        // The asking hub is where nothing is listening, which is what an installation that is
        // switched off looks like from here.
        sqlx::query("UPDATE peer_hubs SET endpoint = $2 WHERE id = $1")
            .bind(&peer)
            .bind(format!("http://127.0.0.1:{}", dead_port()))
            .execute(store.pool())
            .await
            .unwrap();
        crate::federation::announce(
            store.pool(),
            dir.path(),
            &job_id,
            "failed",
            Some(3),
            None,
            Some("the program exited 3"),
        )
        .await;
        // The send runs in a task, so this waits for the failure to be visible as a pending
        // answer rather than for a delay it guessed.
        let mut pending = Vec::new();
        for _ in 0..100 {
            pending = aerie_store::federation::unanswered(store.pool())
                .await
                .unwrap();
            if !pending.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(pending.len(), 1, "the failed send was not left pending");
        assert!(pending[0].answered_at.is_none());
        assert_eq!(
            aerie_store::federation::results(store.pool(), &peer)
                .await
                .unwrap()
                .len(),
            0,
            "an answer that never left was recorded as delivered"
        );

        // The retry finds the request and sends it once the peer is reachable.
        sqlx::query("UPDATE peer_hubs SET endpoint = $2 WHERE id = $1")
            .bind(&peer)
            .bind(format!("http://127.0.0.1:{}", address.port()))
            .execute(store.pool())
            .await
            .unwrap();
        let (sent, refused, failures) = crate::federation::resend(store.pool(), &master)
            .await
            .unwrap();
        assert_eq!((sent, refused), (1, 0), "the retry failed: {failures:?}");
        let rows = aerie_store::federation::results(store.pool(), &peer)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the retried answer did not arrive: {rows:?}");
        assert_eq!(rows[0].status, "failed");
        assert_eq!(rows[0].exit_code, Some(3));
        assert_eq!(rows[0].reason.as_deref(), Some("the program exited 3"));

        // And it is not sent twice.
        let (sent, refused, failures) = crate::federation::resend(store.pool(), &master)
            .await
            .unwrap();
        assert_eq!(
            (sent, refused),
            (0, 0),
            "the retry sent it again: {failures:?}"
        );
        assert!(
            aerie_store::federation::unanswered(store.pool())
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_can_ask_how_a_shared_projects_review_stands_without_learning_who_reviews() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        let team: String = sqlx::query_scalar("SELECT team_id FROM peer_hubs WHERE id = $1")
            .bind(&peer)
            .fetch_one(store.pool())
            .await
            .unwrap();
        let owner: String = sqlx::query_scalar("SELECT id FROM users LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "shared-one")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &project.id, &team)
            .await
            .unwrap();
        aerie_store::reviews::define(
            store.pool(),
            &aerie_store::reviews::NewProcess {
                project_id: &project.id,
                steps: &["review".to_owned()],
                quorum: 2,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &owner,
            },
        )
        .await
        .unwrap();

        // Nothing is visible until the project is, which is what makes the level a decision.
        let answer = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::reviews_body(),
        )
        .await
        .unwrap();
        assert_eq!(
            answer.body["reviews"].to_string(),
            "[]",
            "a private project's review was shown: {:?}",
            answer.body
        );

        aerie_store::teams::set_project_visibility(
            store.pool(),
            &project.id,
            aerie_store::teams::Visibility::Team,
        )
        .await
        .unwrap();
        let answer = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::reviews_body(),
        )
        .await
        .unwrap();
        let rows = answer.body["reviews"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            rows.len(),
            1,
            "the review was not reported: {:?}",
            answer.body
        );
        assert_eq!(rows[0]["project"], "shared-one");
        assert_eq!(rows[0]["quorum"], 2);
        assert_eq!(rows[0]["assignments"], 0);
        assert_eq!(rows[0]["pending"], 0);
        // The answer is counts and role names. An identifier from this installation would be
        // a handle on a row a peer has no business addressing.
        let text = answer.body.to_string();
        assert!(
            !text.contains(&project.id) && !text.contains(&team),
            "the answer leaked an identifier: {text}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_sees_the_team_visible_project_names_of_the_team_it_was_paired_for() {
        let (store, _signing, address) = federation_listener().await;
        let master = aerie_store::secret_store::MasterKey::from_bytes([7u8; 32]);
        let (peer, _fingerprint) = pair_self(&store, &master, address).await;
        // The team the peer was paired for is the one on its own row, so the test takes it
        // from there rather than making one up.
        let team: String = sqlx::query_scalar("SELECT team_id FROM peer_hubs WHERE id = $1")
            .bind(&peer)
            .fetch_one(store.pool())
            .await
            .unwrap();
        let shared = aerie_store::projects::create(store.pool(), "shared-one")
            .await
            .unwrap();
        let quiet = aerie_store::projects::create(store.pool(), "private-one")
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &shared.id, &team)
            .await
            .unwrap();
        aerie_store::teams::share_project(store.pool(), &quiet.id, &team)
            .await
            .unwrap();
        aerie_store::teams::set_project_visibility(
            store.pool(),
            &shared.id,
            aerie_store::teams::Visibility::Team,
        )
        .await
        .unwrap();

        let answer = crate::federation::send(
            store.pool(),
            &master,
            &peer,
            &crate::federation::projects_body(),
        )
        .await
        .unwrap();
        let names = answer.body["projects"].to_string();
        assert!(
            names.contains("shared-one"),
            "the shared project is missing from the answer: {:?}",
            answer.body
        );
        assert!(
            !names.contains("private-one"),
            "a private project was shown to a peer: {:?}",
            answer.body
        );
        // A name is what a peer gets, and nothing it could address a request to.
        assert!(
            !names.contains(&shared.id),
            "the answer leaked a project identifier: {:?}",
            answer.body
        );
        store.close().await;
    }

    /// The machine identifier the secret routes are tested with. A machine identifier is a
    /// UUID, so a short name would be refused before the store is reached.
    const SECRET_MACHINE: &str = "00000000-0000-0000-0000-000000000001";

    /// A listener over a store with one active machine, for the secret routes.
    async fn secret_listener() -> (aerie_store::Store, SocketAddr) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), SECRET_MACHINE).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(state);
        let options = std::sync::Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, state, None, options));
        (store, address)
    }

    #[tokio::test]
    async fn a_secret_request_becomes_a_pending_lease_and_never_a_value() {
        // The shape a model's tool call takes: the client posts the request, and the answer is
        // a lease and a state. The value is not in either direction.
        let (store, address) = secret_listener().await;
        let body = format!(
            r#"{{"machine":"{SECRET_MACHINE}","job":"job-1","reference":"","scope":"fd","field":"AERIE_SECRET_FD","purpose":"the migration needs the database password"}}"#
        )
        .into_bytes();
        let body = body.as_slice();
        let (status, answer) = send(
            address,
            &head("POST", SECRET_REQUEST_PATH, Some(GOOD_TOKEN), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 201, "{answer}");
        assert_eq!(answer["state"], "pending");
        assert_eq!(answer["scope"], "fd");
        assert_eq!(answer["field"], "AERIE_SECRET_FD");
        let lease = answer["lease"].as_str().unwrap().to_owned();
        assert!(!answer.to_string().contains("password"), "{answer}");

        // The state route reports the same lease and no value, before and after an answer.
        let (status, state) = send(
            address,
            &head(
                "GET",
                &format!("{SECRET_LEASE_PATH_PREFIX}{lease}"),
                Some(GOOD_TOKEN),
                0,
            ),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{state}");
        assert_eq!(state["state"], "pending");
        assert!(state.get("value").is_none(), "{state}");

        // The second request from the agent, when the job reaches the machine, is the same
        // lease: one request, one prompt.
        let again = aerie_store::secret_leases::reusable(
            store.pool(),
            SECRET_MACHINE,
            "job-1",
            "",
            aerie_store::secret_leases::Scope::Fd,
            "AERIE_SECRET_FD",
        )
        .await
        .unwrap()
        .expect("the lease is reusable");
        assert_eq!(again.id, lease);
        store.close().await;
    }

    #[tokio::test]
    async fn a_secret_request_for_another_machine_is_refused_before_a_prompt() {
        let (store, address) = secret_listener().await;
        let body = br#"{"machine":"00000000-0000-0000-0000-000000000009","job":"job-1","purpose":"anything"}"#;
        let (status, answer) = send(
            address,
            &head("POST", SECRET_REQUEST_PATH, Some(GOOD_TOKEN), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 404, "{answer}");
        assert!(
            aerie_store::secret_leases::in_state(
                store.pool(),
                aerie_store::secret_leases::State::Pending
            )
            .await
            .unwrap()
            .is_empty(),
            "a refused request must leave no lease"
        );
        store.close().await;
    }

    /// A listener over a store with one paired peer and one active machine.
    async fn federation_listener() -> (aerie_store::Store, ed25519_dalek::SigningKey, SocketAddr) {
        let (store, signing, _peer) = paired_peer().await;
        aerie_store::jobs::ensure_local_machine(store.pool(), "machine-1")
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(state);
        let options = std::sync::Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, state, None, options));
        (store, signing, address)
    }

    /// Posts one signed body and returns the answer.
    async fn post_signed(
        address: SocketAddr,
        signing: &ed25519_dalek::SigningKey,
        nonce: &str,
        body: &str,
    ) -> serde_json::Value {
        let now = aerie_core::now_unix();
        let envelope = envelope(signing, nonce, now, body);
        let request = head("POST", FEDERATION_PATH, None, envelope.len());
        let (_, answer) = send(address, &request, envelope.as_bytes()).await;
        answer
    }

    #[tokio::test]
    async fn a_peer_grant_forwards_one_call_and_is_charged() {
        let base = start_provider_with_usage("forwarded", 3, 4).await;
        let dir = tempfile::tempdir().unwrap();
        let (store, _hub, owner) = routing_hub(None).await;
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &base,
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let (grant, token) = aerie_store::peer_grants::mint(
            store.pool(),
            &aerie_store::peer_grants::NewGrant {
                grantor: &owner,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "ada",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[aerie_store::grants::Purpose::General],
                caps: aerie_store::grants::Caps {
                    tokens_per_day: Some(1_000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: aerie_core::now_unix() + 3_600,
            },
        )
        .await
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(fake);
        let options = std::sync::Arc::new(
            canonical_options(Options {
                data_dir: Some(dir.path().to_path_buf()),
                ..Options::default()
            })
            .await
            .unwrap(),
        );
        tokio::spawn(serve_listener(listener, state, None, options));

        let body = br#"{"model":"small","messages":[{"role":"user","content":"hi"}]}"#;
        let (status, answer) = send(
            address,
            &head("POST", PEER_PROVIDER_PATH, Some(&token), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["choices"][0]["message"]["content"], "forwarded");
        assert_eq!(answer["usage"]["prompt_tokens"], 3);
        assert_eq!(answer["aerie"]["grant"], grant);
        let day = crate::cli::utc_day(aerie_core::now_unix());
        let usage = aerie_store::peer_grants::usage(store.pool(), &grant, &day)
            .await
            .unwrap();
        assert_eq!(usage.tokens_today, 7, "the forwarded call was not charged");

        // A model outside the grant, and an unknown token, never reach the provider.
        let wrong_model = br#"{"model":"large","messages":[{"role":"user","content":"hi"}]}"#;
        let (status, _) = send(
            address,
            &head("POST", PEER_PROVIDER_PATH, Some(&token), wrong_model.len()),
            wrong_model,
        )
        .await;
        assert_eq!(status, 403);
        let (status, _) = send(
            address,
            &head(
                "POST",
                PEER_PROVIDER_PATH,
                Some("aerie-peer-wrong"),
                body.len(),
            ),
            body,
        )
        .await;
        assert_eq!(status, 403);
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_forwarded_call_uses_the_granted_providers_key_pool_and_its_caps() {
        let base = start_provider_with_usage("pooled", 2, 3).await;
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let (store, _hub, owner) = routing_hub(None).await;
        let provider_id = aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &base,
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let sealer = crate::secrets::sealer_for(store.pool(), dir.path())
            .await
            .unwrap();
        let key = aerie_store::provider_keys::add(
            store.pool(),
            &provider_id,
            "one",
            &sealer.seal("pooled-key").unwrap(),
            1_000,
            0,
        )
        .await
        .unwrap();
        let (grant, token) = aerie_store::peer_grants::mint(
            store.pool(),
            &aerie_store::peer_grants::NewGrant {
                grantor: &owner,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "ada",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[aerie_store::grants::Purpose::General],
                caps: aerie_store::grants::Caps {
                    tokens_per_day: Some(1_000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: aerie_core::now_unix() + 3_600,
            },
        )
        .await
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(fake);
        let options = std::sync::Arc::new(
            canonical_options(Options {
                data_dir: Some(dir.path().to_path_buf()),
                ..Options::default()
            })
            .await
            .unwrap(),
        );
        tokio::spawn(serve_listener(listener, state, None, options));

        let body = br#"{"model":"small","messages":[{"role":"user","content":"hi"}]}"#;
        let (status, answer) = send(
            address,
            &head("POST", PEER_PROVIDER_PATH, Some(&token), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "{answer}");
        let day = crate::cli::utc_day(aerie_core::now_unix());
        let used = aerie_store::provider_keys::used(store.pool(), &key.id, &day)
            .await
            .unwrap();
        assert_eq!(used.calls, 1, "the forwarded call did not use the pool key");
        assert_eq!(used.tokens(), 5);

        // The key's own cap now refuses the next forwarded call, before the provider is asked.
        aerie_store::provider_keys::set_caps(store.pool(), &key.id, 1, 0)
            .await
            .unwrap();
        let (status, answer) = send(
            address,
            &head("POST", PEER_PROVIDER_PATH, Some(&token), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 403, "{answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("quarantined"),
            "{answer}"
        );
        let _ = grant;
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_peer_access_decision_stores_the_token_it_carried_and_a_denial_revokes_it() {
        let (store, _signing, peer) = paired_peer().await;
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let fingerprint: String =
            sqlx::query_scalar("SELECT fingerprint FROM peer_hubs WHERE id = $1")
                .bind(&peer)
                .fetch_one(store.pool())
                .await
                .unwrap();
        let body = serde_json::json!({
            "kind": "access.decision",
            "request": "peer-req-1",
            "decision": "allow-once",
            "token": "aerie-peer-secret",
            "grant": "grant-1",
            "provider": "local",
            "models": ["small"],
            "expires_at": aerie_core::now_unix() + 3_600,
        })
        .to_string();
        let answer = accept_access_decision(store.pool(), Some(dir.path()), &fingerprint, &body)
            .await
            .unwrap();
        assert_eq!(answer["ok"], true);
        let tokens = aerie_store::peer_tokens::active(store.pool(), aerie_core::now_unix())
            .await
            .unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].provider, "local");
        assert_eq!(tokens[0].models, vec!["small".to_owned()]);
        // The sealed value is not the token.
        let sealed: String = sqlx::query_scalar("SELECT sealed_token FROM peer_tokens LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_ne!(sealed, "aerie-peer-secret");

        let denied = serde_json::json!({
            "kind": "access.decision",
            "request": "peer-req-1",
            "decision": "deny",
            "grant": "grant-1",
        })
        .to_string();
        accept_access_decision(store.pool(), Some(dir.path()), &fingerprint, &denied)
            .await
            .unwrap();
        assert!(
            aerie_store::peer_tokens::active(store.pool(), aerie_core::now_unix())
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_held_peer_token_forwards_the_call_and_stores_the_turn() {
        let base = start_provider_with_usage("forwarded", 2, 3).await;
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let (store, _signing, peer) = paired_peer().await;
        sqlx::query("UPDATE peer_hubs SET endpoint = $2 WHERE id = $1")
            .bind(&peer)
            .bind(&base)
            .execute(store.pool())
            .await
            .unwrap();
        let fingerprint: String =
            sqlx::query_scalar("SELECT fingerprint FROM peer_hubs WHERE id = $1")
                .bind(&peer)
                .fetch_one(store.pool())
                .await
                .unwrap();
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let sealer = crate::secrets::sealer_for(store.pool(), dir.path())
            .await
            .unwrap();
        aerie_store::peer_tokens::store(
            store.pool(),
            &aerie_store::peer_tokens::NewToken {
                peer_hub_id: &peer,
                peer_fingerprint: &fingerprint,
                grant_id: "grant-1",
                provider: "local",
                models: &["small".to_owned()],
                purposes: &[aerie_store::grants::Purpose::General],
                sealed: &sealer.seal("aerie-peer-secret").unwrap(),
                expires_at: aerie_core::now_unix() + 3_600,
            },
        )
        .await
        .unwrap();
        let hub = std::sync::Arc::new(Hub::new(
            store.pool().clone(),
            None,
            0,
            Some(dir.path().to_path_buf()),
        ));
        let answer = hub.ask(&owner, "hello", Some("auto")).await.unwrap();
        assert_eq!(answer.reply, "forwarded");
        assert_eq!(answer.usage.input_tokens, 2);
        assert_eq!(answer.usage.output_tokens, 3);
        assert_eq!(answer.model, "small");
        let conversations = aerie_store::conversations::list(store.pool(), &owner, 10)
            .await
            .unwrap();
        assert_eq!(conversations.len(), 1);
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_peer_memory_share_is_imported_once_and_names_its_origin() {
        let (store, signing, address) = federation_listener().await;
        let body = serde_json::json!({
            "kind": "memory.share",
            "scope": "workspace",
            "scope_key": "aerie",
            "entries": [{
                "id": "entry-1",
                "text": "the release branch is cut on Thursday",
                "kind": "fact",
                "source": "peer",
                "author": "owner",
                "confidence": 0.9,
                "expires_at": null
            }]
        })
        .to_string();
        let answer = post_signed(address, &signing, "share-1", &body).await;
        assert_eq!(answer["imported"], 1, "{answer}");
        let entries = aerie_store::memory::list(store.pool(), None, None)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "the release branch is cut on Thursday");
        assert!(!entries[0].shared);
        assert!(!entries[0].origin_peer.is_empty());

        // The same message again is not a second row.
        let again = post_signed(address, &signing, "share-2", &body).await;
        assert_eq!(again["skipped"], 1, "{again}");
        assert_eq!(
            aerie_store::memory::list(store.pool(), None, None)
                .await
                .unwrap()
                .len(),
            1
        );

        // A scope that does not travel is refused in the answer, not stored.
        let wrong = body.replace("\"workspace\"", "\"machine\"");
        let refused = post_signed(address, &signing, "share-3", &wrong).await;
        assert!(
            refused["refused"]
                .as_str()
                .unwrap_or_default()
                .contains("scope"),
            "{refused}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_access_request_is_stored_for_the_owner_and_a_resend_joins_it() {
        let (store, _signing, peer) = paired_peer().await;
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let fingerprint: String =
            sqlx::query_scalar("SELECT fingerprint FROM peer_hubs WHERE id = $1")
                .bind(&peer)
                .fetch_one(store.pool())
                .await
                .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        let body = serde_json::json!({
            "kind": "access.request",
            "request": {
                "id": "peer-req-1",
                "member": "ada",
                "kind": "provider",
                "scope_type": "team",
                "scope_id": "lab",
                "summary": "small for review",
                "reason": "a second family",
                "provider": "local",
                "models": ["small"],
                "purposes": ["general"],
            }
        })
        .to_string();
        let answer = accept_access_request(store.pool(), &fingerprint, &body)
            .await
            .unwrap();
        assert_eq!(answer["state"], "open");
        let again = accept_access_request(store.pool(), &fingerprint, &body)
            .await
            .unwrap();
        assert_eq!(again["request"], answer["request"]);
        let rows = aerie_store::peer_requests::recent_for(store.pool(), &owner, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].peer_member, "ada");
        assert_eq!(rows[0].provider, "local");
        assert_eq!(rows[0].state, "open");
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_can_ask_for_a_status_and_gets_counts_and_not_a_machine_list() {
        let (store, signing, address) = federation_listener().await;
        let answer = post_signed(address, &signing, "nonce-status", r#"{"kind":"status"}"#).await;
        assert_eq!(
            answer["machines"], 1,
            "the status did not count the machine: {answer}"
        );
        assert_eq!(answer["jobs_open"], 0);
        assert!(answer["version"].is_string());
        // The answer holds no machine identifier, because a count is what this
        // installation decided to tell a peer.
        assert!(
            !answer.to_string().contains("machine-1"),
            "the status leaked a machine identifier: {answer}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_delegated_job_is_queued_under_this_installations_own_chain() {
        let (store, signing, address) = federation_listener().await;
        let body = json!({
            "kind": "job.run",
            "machine": "machine-1",
            "argv": ["uname", "-a"],
            "cwd": "/tmp",
            "origin_job": "origin-job-7",
        })
        .to_string();
        let answer = post_signed(address, &signing, "nonce-job", &body).await;
        let job = answer["job"].as_str().unwrap_or_default().to_owned();
        assert!(!job.is_empty(), "the delegated job was refused: {answer}");
        assert_eq!(answer["risk_class"], "R0");
        // The job exists here, queued, and names no account: a peer is not one.
        let row =
            sqlx::query("SELECT machine_id, requested_by, status, model FROM jobs WHERE id = $1")
                .bind(&job)
                .fetch_one(store.pool())
                .await
                .unwrap();
        use sqlx::Row as _;
        assert_eq!(row.try_get::<String, _>("machine_id").unwrap(), "machine-1");
        assert!(
            row.try_get::<Option<String>, _>("requested_by")
                .unwrap()
                .is_none(),
            "a delegated job borrowed an account"
        );
        assert_eq!(row.try_get::<String, _>("status").unwrap(), "queued");
        // The origin's identifier is in this installation's audit chain, which is what
        // joins the two records.
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'job.delegated_in'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(
            detail.contains("origin-job-7"),
            "the chain lost the origin: {detail}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn delegation_refuses_work_that_needs_an_approval_issued_here() {
        let (store, signing, address) = federation_listener().await;
        // `pip install` is R2: it needs a per-action approval from this installation's
        // owner, which a peer cannot present.
        let body = json!({
            "kind": "job.run",
            "machine": "machine-1",
            "argv": ["pip", "install", "requests"],
            "cwd": "/tmp",
            "origin_job": "origin-job-8",
        })
        .to_string();
        let answer = post_signed(address, &signing, "nonce-r2", &body).await;
        let refused = answer["refused"].as_str().unwrap_or_default();
        assert!(
            refused.contains("needs an approval issued by this installation"),
            "the refusal says something else: {answer}"
        );
        // And nothing was queued.
        let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(queued, 0, "a refused delegation left a job behind");
        store.close().await;
    }

    #[tokio::test]
    async fn delegation_refuses_a_machine_that_is_not_active_here() {
        let (store, signing, address) = federation_listener().await;
        let body = json!({
            "kind": "job.run",
            "machine": "someone-elses-machine",
            "argv": ["uname", "-a"],
            "cwd": "/tmp",
            "origin_job": "origin-job-9",
        })
        .to_string();
        let answer = post_signed(address, &signing, "nonce-machine", &body).await;
        let refused = answer["refused"].as_str().unwrap_or_default();
        assert!(
            refused.contains("an active machine"),
            "the refusal says something else: {answer}"
        );
        store.close().await;
    }

    const STREAM_BODY: &[u8] =
        br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}],"stream":true}"#;

    #[test]
    fn a_model_scope_refuses_a_model_it_does_not_name() {
        let caller = Caller {
            key_id: "k".to_owned(),
            user_id: "u".to_owned(),
            models: vec!["aerie".to_owned()],
            machines: Vec::new(),
            project: None,
            admin: false,
        };
        assert!(model_allowed(&caller, "aerie").is_ok());
        let response = model_allowed(&caller, "gpt-4o").unwrap_err();
        assert_eq!(
            response.status, 404,
            "an unknown model is a 404 to a client"
        );
        // No scope means no limit.
        let open = Caller {
            models: Vec::new(),
            ..caller.clone()
        };
        assert!(model_allowed(&open, "anything").is_ok());
    }

    #[test]
    fn the_machine_header_and_the_key_scope_intersect() {
        let caller = Caller {
            key_id: "k".to_owned(),
            user_id: "u".to_owned(),
            models: Vec::new(),
            machines: vec!["m-1".to_owned(), "m-2".to_owned()],
            project: None,
            admin: false,
        };
        // No header: the key's own list.
        assert_eq!(
            machine_scope(&caller, &[]).unwrap_or_default(),
            vec!["m-1".to_owned(), "m-2".to_owned()]
        );
        // A header narrows it.
        assert_eq!(
            machine_scope(&caller, &["X-Aerie-Machines: m-2"]).unwrap_or_default(),
            vec!["m-2".to_owned()]
        );
        // A header cannot widen it.
        let response = machine_scope(&caller, &["X-Aerie-Machines: m-9"]).unwrap_err();
        assert_eq!(response.status, 403);
        // An empty header is a mistake, not a wildcard.
        let response = machine_scope(&caller, &["X-Aerie-Machines:  "]).unwrap_err();
        assert_eq!(response.status, 400);
    }

    #[test]
    fn an_unscoped_key_is_narrowed_by_the_header_alone() {
        let caller = Caller {
            key_id: "k".to_owned(),
            user_id: "u".to_owned(),
            models: Vec::new(),
            machines: Vec::new(),
            project: None,
            admin: false,
        };
        assert_eq!(
            machine_scope(&caller, &["X-Aerie-Machines: m-3"]).unwrap_or_default(),
            vec!["m-3".to_owned()]
        );
        assert!(machine_scope(&caller, &[]).unwrap_or_default().is_empty());
    }

    fn chat_head(origin: Option<&str>, length: usize) -> String {
        let origin = origin
            .map(|value| format!("Origin: {value}\r\n"))
            .unwrap_or_default();
        format!(
            "POST {CHAT_PATH} HTTP/1.1\r\nHost: test\r\n{origin}Authorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        )
    }

    async fn stream_request(
        address: SocketAddr,
        body: &[u8],
        origin: Option<&str>,
    ) -> (u16, String, String) {
        let mut request = chat_head(origin, body.len()).into_bytes();
        request.extend_from_slice(body);
        let (status, head, reply) = raw(address, std::str::from_utf8(&request).unwrap()).await;
        (status, head, String::from_utf8(reply).unwrap())
    }

    fn chunk_of(line: &str) -> ChatCompletionChunk {
        serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap()
    }

    fn response_header(head: &str, name: &str) -> Option<String> {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn head(method: &str, path: &str, token: Option<&str>, length: usize) -> String {
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        format!(
            "{method} {path} HTTP/1.1\r\nHost: test\r\n{auth}Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        )
    }

    const OWNER_SECRET: &str = "owner-secret-0123456789abcdef0123456789abcdef";

    fn owner_options() -> Options {
        Options {
            owner_secret: Some(OWNER_SECRET.to_owned()),
            ..Options::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn owner_request_head(
        host: &str,
        method: &str,
        path: &str,
        length: usize,
        origin: Option<&str>,
        secret: Option<&str>,
        content_type: Option<&str>,
    ) -> String {
        let origin = origin
            .map(|value| format!("Origin: {value}\r\n"))
            .unwrap_or_default();
        let secret = secret
            .map(|value| format!("{OWNER_SECRET_HEADER}: {value}\r\n"))
            .unwrap_or_default();
        let content_type = content_type
            .map(|value| format!("Content-Type: {value}\r\n"))
            .unwrap_or_default();
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{origin}{secret}{content_type}Content-Length: {length}\r\n\r\n"
        )
    }

    /// Builds the request a window makes: bound loopback Host, own Origin, and the per-launch secret.
    fn owner_head(address: SocketAddr, method: &str, path: &str, length: usize) -> String {
        owner_request_head(
            &address.to_string(),
            method,
            path,
            length,
            Some(&format!("http://{address}")),
            Some(OWNER_SECRET),
            Some("application/json"),
        )
    }

    /// A chat request from the window that also carries a bearer key and optional extra headers.
    fn window_chat_head(address: SocketAddr, token: &str, extra: &str, length: usize) -> String {
        format!(
            "POST {CHAT_PATH} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\n\
             {OWNER_SECRET_HEADER}: {OWNER_SECRET}\r\nAuthorization: Bearer {token}\r\n\
             Content-Type: application/json\r\n{extra}Content-Length: {length}\r\n\r\n"
        )
    }

    /// A state with a store and nothing else, which is what the first-run route needs.
    struct SetupState {
        pool: AnyPool,
    }

    impl Api for SetupState {
        async fn caller_for_token(&self, _token: &str) -> Result<Option<Caller>> {
            Ok(None)
        }

        async fn ask(
            &self,
            _user_id: &str,
            _prompt: &str,
            _model: Option<&str>,
        ) -> Result<Answered> {
            Err(AerieError::Config("the first run asks no model".to_owned()))
        }

        async fn embed(&self, _user_id: &str, _input: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(AerieError::Config(
                "the first run asks for no embedding".to_owned(),
            ))
        }

        fn model(&self) -> &str {
            "none"
        }

        fn pool(&self) -> Option<&AnyPool> {
            Some(&self.pool)
        }
    }

    #[tokio::test]
    async fn the_first_run_route_is_closed_until_a_token_says_otherwise() {
        // The page is reachable before the hub has an account, so the token printed at startup is
        // the only thing between the open port and an owner account.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let state = SetupState {
            pool: store.pool().clone(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let options = Arc::new(
            canonical_options(Options {
                ui_dir: None,
                allow_origins: Vec::new(),
                requests_per_minute: 0,
                data_dir: Some(dir.path().to_path_buf()),
                pass_through: false,
                sessions: None,
                owner_secret: None,
            })
            .await
            .unwrap(),
        );
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));

        let (status, _, body) = raw(address, &get(crate::setup::PATH)).await;
        assert_eq!(status, 200);
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status["needs_setup"], true, "{status}");

        let body = serde_json::json!({
            "owner": "owner",
            "password": "a long password 1",
            "provider": {
                "name": "neuralwatt",
                "kind": "openai-compatible",
                "base_url": "https://api.example.test/v1",
                "models": ["a-model"],
                "api_key": "sk-the-key",
            }
        })
        .to_string();
        let without = format!(
            "POST {} HTTP/1.1\r\nHost: test\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            crate::setup::PATH,
            body.len()
        );
        let (status, _, _) = raw(address, &without).await;
        assert_eq!(status, 401, "a first run without a token was accepted");
        assert!(!crate::setup::status(store.pool()).await.unwrap().has_owner);

        let token = crate::setup::announce(store.pool(), "127.0.0.1:1", "owner")
            .await
            .unwrap();
        let with = format!(
            "POST {} HTTP/1.1\r\nHost: test\r\nX-Aerie-Setup-Token: {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            crate::setup::PATH,
            body.len()
        );
        let (status, _, body) = raw(address, &with).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        assert!(crate::setup::status(store.pool()).await.unwrap().has_owner);

        // The token is spent, and a second run is refused at the route rather than at the write.
        let (status, _, _) = raw(address, &with).await;
        assert_eq!(status, 401, "a spent token was accepted twice");
        store.close().await;
    }

    #[tokio::test]
    async fn an_artifact_a_pairing_does_not_carry_is_refused_by_name_and_reason() {
        // A pairing says two installations may coordinate work. A peer that asks for anything else
        // gets an answer that names the artifact and the reason, on a 200: the message was
        // authentic and the answer is "no", which is not an HTTP error. An attacker who guessed a
        // kind and signed nothing is refused before this point, which the last assertion covers.
        use ed25519_dalek::Signer as _;
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        aerie_store::federation::pair(store.pool(), &team, "https://peer.example", &public, &actor)
            .await
            .unwrap();

        // One signed message, exactly as a peer would build it.
        let signed = |kind: &str, nonce: &str| {
            let body = format!(r#"{{"kind":"{kind}"}}"#);
            // The three fields the signature covers, in the one place that decides the shape.
            let issued_at = aerie_core::now_unix();
            let signature = aerie_core::hash::hex_encode(
                signing
                    .sign(&aerie_store::federation::signed_bytes(
                        nonce, issued_at, &body,
                    ))
                    .to_bytes()
                    .as_slice(),
            );
            let envelope = serde_json::json!({
                // The fingerprint is the SHA-256 of the key bytes, not the key: `pair` computes
                // it that way, and a peer that sent the key where the fingerprint goes is a peer
                // this installation has never heard of.
                "fingerprint": aerie_core::hash::sha256_hex(
                    signing.verifying_key().as_bytes()
                ),
                "nonce": nonce,
                "issued_at": issued_at,
                "body": body,
                "signature": signature,
            });
            let text = envelope.to_string();
            let request = format!(
                "POST {FEDERATION_PATH} HTTP/1.1\r\nHost: test\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            );
            request
        };

        for (index, (artifact, reason)) in crate::federation::NOT_IMPLIED.iter().enumerate() {
            let request = signed(artifact, &format!("nonce-artifact-{index}"));
            let end = head_end(request.as_bytes()).unwrap();
            let answer =
                federation_message(Some(store.pool()), None, request.as_bytes(), end).await;
            assert_eq!(
                answer.status,
                200,
                "{artifact} was not a 200: {}",
                String::from_utf8_lossy(&answer.body)
            );
            let body = String::from_utf8_lossy(&answer.body);
            assert!(
                body.contains(artifact),
                "{artifact} was refused without naming it: {body}"
            );
            assert!(
                body.contains(reason),
                "{artifact} was refused without its reason: {body}"
            );
        }

        // An operation is refused for its own reason: a pairing does not let one installation
        // change state in the other, and the answer says which local call the peer should make.
        for (index, (operation, reason)) in crate::federation::NOT_DELEGATED.iter().enumerate() {
            let request = signed(operation, &format!("nonce-operation-{index}"));
            let end = head_end(request.as_bytes()).unwrap();
            let answer =
                federation_message(Some(store.pool()), None, request.as_bytes(), end).await;
            assert_eq!(
                answer.status,
                200,
                "{operation} was not a 200: {}",
                String::from_utf8_lossy(&answer.body)
            );
            let body = String::from_utf8_lossy(&answer.body);
            assert!(
                body.contains(operation),
                "{operation} was refused without naming it: {body}"
            );
            assert!(
                body.contains(reason),
                "{operation} was refused without its reason: {body}"
            );
        }

        // A carried kind still works, so the refusal list is not answering for everything.
        let request = signed("ping", "nonce-ping");
        let end = head_end(request.as_bytes()).unwrap();
        let answer = federation_message(Some(store.pool()), None, request.as_bytes(), end).await;
        assert_eq!(answer.status, 200);
        assert!(
            String::from_utf8_lossy(&answer.body).contains("\"ok\":true"),
            "{}",
            String::from_utf8_lossy(&answer.body)
        );

        // An unknown kind is a 400 and not a refusal: it is a defect in the caller rather than a
        // decision this installation made.
        let request = signed("nonsense", "nonce-nonsense");
        let end = head_end(request.as_bytes()).unwrap();
        let answer = federation_message(Some(store.pool()), None, request.as_bytes(), end).await;
        assert_eq!(answer.status, 400);
        store.close().await;
    }

    const BODY: &[u8] = br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}]}"#;

    const TOOLS_BODY: &[u8] =
        br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"aerie_run","description":"run a command","parameters":{"type":"object"}}}]}"#;

    const PROPOSAL: &str = r#"{"argv":["uname","-a"],"machine":"m-1","reason":"kernel"}"#;

    const REFUSED_PROPOSAL: &str = r#"{"argv":["rm","-rf","/"],"reason":"clean"}"#;

    /// Builds a UI directory with a shell, one asset, and a file outside it.
    async fn start_ui() -> (SocketAddr, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let ui = dir.path().join("ui");
        std::fs::create_dir(&ui).unwrap();
        std::fs::create_dir(ui.join("assets")).unwrap();
        std::fs::write(
            ui.join("index.html"),
            "<!doctype html><title>aerie shell</title>",
        )
        .unwrap();
        std::fs::write(ui.join("assets/app.js"), "console.log('aerie')").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let (address, _) = start_with(Options {
            ui_dir: Some(ui),
            allow_origins: Vec::new(),
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        (address, dir)
    }

    fn get(path: &str) -> String {
        format!("GET {path} HTTP/1.1\r\nHost: test\r\n\r\n")
    }

    fn get_head(path: &str, token: Option<&str>, origin: Option<&str>) -> String {
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        let origin = origin
            .map(|origin| format!("Origin: {origin}\r\n"))
            .unwrap_or_default();
        format!("GET {path} HTTP/1.1\r\nHost: test\r\n{origin}{auth}\r\n")
    }

    /// Starts a loopback provider that answers one call with `reply`.
    /// Starts a provider on loopback that answers with a usage object.
    async fn start_provider_with_usage(reply: &str, prompt: u64, completion: u64) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = json!({
            "choices": [{"message": {"role": "assistant", "content": reply}}],
            "usage": {"prompt_tokens": prompt, "completion_tokens": completion},
        })
        .to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            let length = body.len();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        format!("http://{address}/v1")
    }

    async fn start_provider(reply: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = json!({
            "choices": [{"message": {"role": "assistant", "content": reply}}],
        })
        .to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            let length = body.len();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });
        format!("http://127.0.0.1:{}/v1", address.port())
    }

    /// Returns the action and the detail JSON of each audit row in order.
    async fn audit_rows(pool: &AnyPool) -> Vec<(String, String)> {
        sqlx::query_as("SELECT action, detail_json FROM audit_events ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_key_over_its_limit_is_refused_with_429() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.limit = Some(std::sync::atomic::AtomicUsize::new(0));
        let state = Arc::new(fake);
        let options = Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));

        // The fake allows two requests and then refuses, so the third is the
        // one that must carry the OpenAI rate-limit shape.
        let mut statuses = Vec::new();
        let mut last = serde_json::Value::Null;
        for _ in 0..3 {
            let (status, body) = send(
                address,
                &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
                BODY,
            )
            .await;
            statuses.push(status);
            last = body;
        }
        assert_eq!(statuses, [200, 200, 429]);
        assert_eq!(last["error"]["type"], "aerie_error");
        assert_eq!(last["error"]["code"], "ratelimitexceeded");
        assert!(
            statuses.contains(&429) && state.prompts.lock().unwrap().len() == 2,
            "the refused request still reached the provider"
        );
    }

    #[test]
    fn the_limiter_holds_a_limit_per_key_and_zero_turns_it_off() {
        let limiter = Limiter::new(2);
        assert!(limiter.allow("a"));
        assert!(limiter.allow("a"));
        assert!(!limiter.allow("a"), "a third request passed a limit of two");
        // Another key has its own bucket.
        assert!(limiter.allow("b"));
        // A limit of zero is off.
        assert!(Limiter::new(0).allow("c"));
    }

    #[test]
    fn the_limiter_refills_at_one_sixtieth_of_its_limit_each_second() {
        // A minute of 60 is one request a second. The bucket starts full, so a
        // caller drains it, waits, and gets a token back. The wait can only be
        // longer than asked, which refills more, so this cannot flake downwards.
        let limiter = Limiter::new(60);
        for _ in 0..60 {
            assert!(limiter.allow("a"));
        }
        assert!(!limiter.allow("a"), "a full bucket gave a 61st request");
        std::thread::sleep(std::time::Duration::from_millis(1_100));
        assert!(limiter.allow("a"), "the bucket did not refill");
    }

    #[tokio::test]
    async fn the_usage_reaches_the_client_through_the_real_provider_path() {
        // The other usage test uses a fake that answers directly. This one goes
        // through the client, so it proves that the provider's `usage` object is
        // read rather than that a value was stored.
        let base_url = start_provider_with_usage("the reply", 13, 5).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: None,
            endpoint: Some(FakeEndpoint {
                broker: crate::broker::Broker::new(),
                base_url,
            }),
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        let options = Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["usage"]["prompt_tokens"], 13);
        assert_eq!(body["usage"]["completion_tokens"], 5);
        assert_eq!(body["usage"]["total_tokens"], 18);
    }

    #[tokio::test]
    async fn a_reply_carries_the_usage_that_the_provider_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.usage = aerie_llm::TokenUsage {
            input_tokens: 11,
            output_tokens: 7,
        };
        let state = Arc::new(fake);
        let options = Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["usage"]["prompt_tokens"], 11);
        assert_eq!(body["usage"]["completion_tokens"], 7);
        assert_eq!(body["usage"]["total_tokens"], 18);
    }

    #[tokio::test]
    async fn a_provider_that_reports_no_usage_gives_zeros() {
        let (address, _) = start().await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["usage"]["prompt_tokens"], 0);
        assert_eq!(body["usage"]["total_tokens"], 0);
    }

    #[tokio::test]
    async fn a_loopback_peer_with_no_key_is_the_owner() {
        // The window has no key and must not need one (ADR 0032). The fake answers as the owner,
        // so the reply is the provider's, and the prompt is recorded against that account.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.loopback = true;
        let state = Arc::new(fake);
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));

        // Without the window secret a loopback request is refused, even when an owner exists.
        let origin = format!("http://{address}");
        let unauthenticated = owner_request_head(
            &address.to_string(),
            "POST",
            CHAT_PATH,
            BODY.len(),
            Some(&origin),
            None,
            Some("application/json"),
        );
        let (status, body) = send(address, &unauthenticated, BODY).await;
        assert_eq!(status, 401, "{body}");
        let wrong = owner_request_head(
            &address.to_string(),
            "POST",
            CHAT_PATH,
            BODY.len(),
            Some(&origin),
            Some("not-the-window-secret"),
            Some("application/json"),
        );
        let (status, body) = send(address, &wrong, BODY).await;
        assert_eq!(status, 401, "{body}");
        assert!(state.prompts.lock().unwrap().is_empty());

        let (status, body) = send(
            address,
            &owner_head(address, "POST", CHAT_PATH, BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["choices"][0]["message"]["content"], "the reply");
        let prompts = state.prompts.lock().unwrap();
        assert_eq!(prompts[0].0, "owner-1", "the request was not the owner's");
    }

    #[tokio::test]
    async fn a_wrong_key_from_loopback_is_refused_rather_than_upgraded() {
        // A person who pasted a key should be told the key is wrong, not silently given the
        // owner's authority.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.loopback = true;
        let state = Arc::new(fake);
        let options = Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(BAD_TOKEN), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 401, "{body}");
        assert!(state.prompts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_loopback_peer_on_a_hub_with_no_owner_is_refused() {
        // Nothing to attribute the request to, so the refusal is the one a missing key earns.
        let fake = Fake::with_reply("the reply");
        match authenticate_chat(&fake, &[], &Options::default(), peer()).await {
            Err(response) => assert_eq!(response.status, 401),
            Ok(_) => panic!("a hub with no owner trusted a loopback peer"),
        }
    }

    #[tokio::test]
    async fn a_remote_peer_with_no_key_is_refused_even_when_the_owner_exists() {
        // The trust is the peer address, not the absence of a key: the same request from another
        // machine is refused.
        let mut fake = Fake::with_reply("the reply");
        fake.loopback = true;
        let remote: SocketAddr = "192.0.2.10:40000".parse().unwrap();
        match authenticate_chat(&fake, &[], &Options::default(), remote).await {
            Err(response) => {
                assert_eq!(response.status, 401);
                let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
                assert_eq!(body["error"]["code"], "invalidapikey");
            }
            Ok(_) => panic!("a remote peer was trusted without a key"),
        }
    }

    /// Adds the headers a local proxy or remote caller might spoof to look local.
    fn spoof_proxy_headers(head: String) -> String {
        head.replacen(
            "Host:",
            "X-Forwarded-For: 127.0.0.1\r\nForwarded: for=127.0.0.1\r\nX-Real-IP: 127.0.0.1\r\nHost:",
            1,
        )
    }

    #[tokio::test]
    async fn a_hostile_origin_is_refused_on_every_window_write() {
        let (address, _) = start_with(owner_options()).await;
        let origin = format!("http://{address}");
        for path in [
            crate::provider_config::PATH,
            crate::privileges::PATH,
            crate::provider_config::KEYS_PATH,
        ] {
            let body = br#"{"action":"nope"}"#;
            let hostile = owner_request_head(
                &address.to_string(),
                "POST",
                path,
                body.len(),
                Some("http://evil.example"),
                Some(OWNER_SECRET),
                Some("application/json"),
            );
            let (status, refused) = send(address, &hostile, body).await;
            assert_eq!(status, 403, "{path}: {refused}");

            let missing = owner_request_head(
                &address.to_string(),
                "POST",
                path,
                body.len(),
                None,
                Some(OWNER_SECRET),
                Some("application/json"),
            );
            let (status, refused) = send(address, &missing, body).await;
            assert_eq!(status, 403, "{path}: {refused}");

            let wrong_type = owner_request_head(
                &address.to_string(),
                "POST",
                path,
                body.len(),
                Some(&origin),
                Some(OWNER_SECRET),
                Some("text/plain"),
            );
            let (status, refused) = send(address, &wrong_type, body).await;
            assert_eq!(status, 400, "{path}: {refused}");
        }
    }

    #[tokio::test]
    async fn a_foreign_host_cannot_reach_a_window_route() {
        let (address, _) = start_with(owner_options()).await;
        let origin = format!("http://{address}");
        let body = br#"{}"#;
        let head = owner_request_head(
            "evil.example",
            "POST",
            crate::provider_config::PATH,
            body.len(),
            Some(&origin),
            Some(OWNER_SECRET),
            Some("application/json"),
        );
        let (status, refused) = send(address, &head, body).await;
        assert_eq!(status, 403, "{refused}");

        let read = owner_request_head(
            &format!("127.0.0.1:{}", address.port().wrapping_add(1)),
            "GET",
            "/window/status",
            0,
            Some(&origin),
            Some(OWNER_SECRET),
            None,
        );
        let (status, _, body) = raw(address, &read).await;
        assert_eq!(status, 403, "{}", String::from_utf8_lossy(&body));
    }

    #[tokio::test]
    async fn a_window_request_without_the_secret_is_refused() {
        let (address, _) = start_with(owner_options()).await;
        let origin = format!("http://{address}");
        for secret in [None, Some("wrong-secret")] {
            let head = owner_request_head(
                &address.to_string(),
                "POST",
                crate::provider_config::PATH,
                b"{}".len(),
                Some(&origin),
                secret,
                Some("application/json"),
            );
            let (status, refused) = send(address, &head, b"{}").await;
            assert_eq!(status, 403, "{refused}");
        }
        // Two secret headers are ambiguous and refused rather than one being picked.
        let duplicated = owner_request_head(
            &address.to_string(),
            "GET",
            "/window/status",
            0,
            Some(&origin),
            Some(OWNER_SECRET),
            None,
        )
        .replacen(
            "Content-Length:",
            &format!("{OWNER_SECRET_HEADER}: {OWNER_SECRET}\r\nContent-Length:"),
            1,
        );
        let (status, _, _) = raw(address, &duplicated).await;
        assert_eq!(status, 403);
    }

    #[tokio::test]
    async fn a_standalone_listener_grants_no_loopback_trust_with_spoofed_proxy_headers() {
        // 5283: a local reverse proxy (tailscale serve, nginx, SSH forward) reaches the hub from
        // 127.0.0.1. A listener the command line started has no window secret, so the peer address,
        // a loopback Host and spoofed forwarding headers grant nothing (ADR 0069).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.loopback = true;
        let state = Arc::new(fake);
        let options = Arc::new(canonical_options(Options::default()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None, options));
        let origin = format!("http://{address}");

        for path in [
            crate::privileges::PATH,
            crate::provider_config::PATH,
            crate::provider_config::KEYS_PATH,
            crate::workspace::BOTS,
            crate::workspace::SCHEDULES,
            "/window/status",
            "/window/approvals",
            SCENE_PATH,
        ] {
            let head = spoof_proxy_headers(owner_request_head(
                &address.to_string(),
                "GET",
                path,
                0,
                Some(&origin),
                None,
                None,
            ));
            let (status, _, body) = raw(address, &head).await;
            assert_eq!(status, 403, "{path}: {}", String::from_utf8_lossy(&body));
        }
        let post = spoof_proxy_headers(owner_request_head(
            &address.to_string(),
            "POST",
            crate::provider_config::KEYS_PATH,
            2,
            Some(&origin),
            None,
            Some("application/json"),
        ));
        let (status, _) = send(address, &post, b"{}").await;
        assert_eq!(status, 403);

        let chat_head = spoof_proxy_headers(format!(
            "POST {CHAT_PATH} HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            BODY.len()
        ));
        let (status, body) = send(address, &chat_head, BODY).await;
        assert_eq!(status, 401, "{body}");
        assert!(state.prompts.lock().unwrap().is_empty());
    }

    /// A raw local TCP relay that mirrors the loopback hop a reverse proxy such as `tailscale serve`
    /// makes when it forwards to 127.0.0.1. It adds no headers and performs no TLS.
    async fn local_proxy(target: SocketAddr) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
                        return;
                    };
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                });
            }
        });
        proxy
    }

    #[tokio::test]
    async fn a_local_tcp_relay_gets_no_owner_trust() {
        // A hub started by the command line behind a proxy: the proxy is loopback, and still gets
        // nothing from /privileges or keyless chat.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("the reply");
        fake.loopback = true;
        let state = Arc::new(fake);
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(canonical_options(Options::default()).await.unwrap()),
        ));
        let proxy = local_proxy(address).await;
        let origin = format!("http://{address}");
        let read = owner_request_head(
            &address.to_string(),
            "GET",
            crate::privileges::PATH,
            0,
            Some(&origin),
            None,
            None,
        );
        let (status, _, _) = raw(proxy, &read).await;
        assert_eq!(status, 403);
        let chat_head = format!(
            "POST {CHAT_PATH} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n",
            BODY.len()
        );
        let (status, body) = send(proxy, &chat_head, BODY).await;
        assert_eq!(status, 401, "{body}");

        let (status, _, _) = raw(proxy, &get_head(MODELS_PATH, Some(GOOD_TOKEN), None)).await;
        assert_eq!(status, 200);
        let request = head("POST", CHAT_PATH, Some(GOOD_TOKEN), BODY.len());
        let (status, body) = send(proxy, &request, BODY).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["choices"][0]["message"]["content"], "the reply");

        // A window-started hub behind the same kind of proxy: without the secret the proxy gets
        // nothing; with the secret the request is still the window's own.
        let (store, window_address) = window_listener().await;
        let window_proxy = local_proxy(window_address).await;
        let window_origin = format!("http://{window_address}");
        let no_secret = owner_request_head(
            &window_address.to_string(),
            "GET",
            "/window/status",
            0,
            Some(&window_origin),
            None,
            None,
        );
        let (status, _, _) = raw(window_proxy, &no_secret).await;
        assert_eq!(status, 403);
        let with_secret = owner_request_head(
            &window_address.to_string(),
            "GET",
            "/window/status",
            0,
            Some(&window_origin),
            Some(OWNER_SECRET),
            None,
        );
        let (status, _, body) = raw(window_proxy, &with_secret).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        store.close().await;
    }

    #[tokio::test]
    async fn the_broadcast_scene_accepts_its_own_token_or_the_window_secret() {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner_id = owner.user_id.to_string();
        let enabled = aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::BroadcastOn,
            Some("lan"),
            &owner_id,
        )
        .await
        .unwrap();
        let token = enabled.broadcast_token.expect("a broadcast token");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        tokio::spawn(serve_listener(
            listener,
            Arc::new(fake),
            None,
            Arc::new(canonical_options(owner_options()).await.unwrap()),
        ));
        let scene =
            |extra: &str| format!("GET {SCENE_PATH} HTTP/1.1\r\nHost: {address}\r\n{extra}\r\n");
        let (status, _, body) = raw(
            address,
            &scene(&format!("{BROADCAST_TOKEN_HEADER}: {token}\r\n")),
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(parsed["bots"].is_array());

        // The desktop's GL orbit child presents the window secret from its environment.
        let (status, _, body) = raw(
            address,
            &scene(&format!("{OWNER_SECRET_HEADER}: {OWNER_SECRET}\r\n")),
        )
        .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));

        let (status, _, _) = raw(address, &scene("")).await;
        assert_eq!(status, 403, "the scene needs one of the two credentials");
        let (status, _, _) = raw(
            address,
            &scene(&format!("{OWNER_SECRET_HEADER}: wrong-secret\r\n")),
        )
        .await;
        assert_eq!(status, 403);
        let (status, _, _) = raw(
            address,
            &scene(&format!("{BROADCAST_TOKEN_HEADER}: wrong\r\n")),
        )
        .await;
        assert_eq!(status, 403);

        // A broadcast route still refuses a foreign Origin (even with its own token) and a
        // foreign Host.
        let foreign_origin = scene(&format!(
            "Origin: http://evil.example\r\n{BROADCAST_TOKEN_HEADER}: {token}\r\n"
        ));
        let (status, _, _) = raw(address, &foreign_origin).await;
        assert_eq!(status, 403, "a foreign Origin on the scene is refused");
        let foreign_host = format!(
            "GET {SCENE_PATH} HTTP/1.1\r\nHost: evil.example\r\n{BROADCAST_TOKEN_HEADER}: {token}\r\n\r\n"
        );
        let (status, _, _) = raw(address, &foreign_host).await;
        assert_eq!(status, 403, "a foreign Host on the scene is refused");

        // Rotation revokes the old token at once.
        let rotated = aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::BroadcastRotate,
            None,
            &owner_id,
        )
        .await
        .unwrap();
        let new_token = rotated.broadcast_token.expect("the rotated token");
        let (status, _, _) = raw(
            address,
            &scene(&format!("{BROADCAST_TOKEN_HEADER}: {token}\r\n")),
        )
        .await;
        assert_eq!(status, 403);
        let (status, _, _) = raw(
            address,
            &scene(&format!("{BROADCAST_TOKEN_HEADER}: {new_token}\r\n")),
        )
        .await;
        assert_eq!(status, 200);

        // The verify route uses the token in the body and needs no window secret.
        let body = serde_json::to_vec(&serde_json::json!({ "token": new_token })).unwrap();
        let verify = owner_request_head(
            &address.to_string(),
            "POST",
            crate::management::VERIFY_PATH,
            body.len(),
            None,
            None,
            Some("application/json"),
        );
        let (status, answer) = send(address, &verify, &body).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["valid"], true);
        // A foreign Origin is refused on the broadcast verify route too.
        let foreign_verify = owner_request_head(
            &address.to_string(),
            "POST",
            crate::management::VERIFY_PATH,
            body.len(),
            Some("http://evil.example"),
            None,
            Some("application/json"),
        );
        let (status, _) = send(address, &foreign_verify, &body).await;
        assert_eq!(status, 403);
        let foreign_claim = owner_request_head(
            &address.to_string(),
            "POST",
            crate::management::CLAIM_PATH,
            2,
            Some("http://evil.example"),
            None,
            Some("application/json"),
        );
        let (status, _) = send(address, &foreign_claim, b"{}").await;
        assert_eq!(status, 403);

        // Disabling the broadcast revokes the scene token too.
        aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::BroadcastOff,
            None,
            &owner_id,
        )
        .await
        .unwrap();
        let (status, _, _) = raw(
            address,
            &scene(&format!("{BROADCAST_TOKEN_HEADER}: {new_token}\r\n")),
        )
        .await;
        assert_eq!(status, 403);
        store.close().await;
    }

    #[tokio::test]
    async fn a_wildcard_bound_listener_accepts_a_loopback_broadcast_host() {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let enabled = aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::BroadcastOn,
            Some("lan"),
            &owner.user_id.to_string(),
        )
        .await
        .unwrap();
        let token = enabled.broadcast_token.expect("a broadcast token");
        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let bound = listener.local_addr().unwrap();
        assert!(bound.ip().is_unspecified());
        let connect: SocketAddr = format!("127.0.0.1:{}", bound.port()).parse().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        tokio::spawn(serve_listener(
            listener,
            Arc::new(fake),
            None,
            Arc::new(canonical_options(owner_options()).await.unwrap()),
        ));
        let host = format!("127.0.0.1:{}", bound.port());
        let request = format!(
            "GET {SCENE_PATH} HTTP/1.1\r\nHost: {host}\r\n{BROADCAST_TOKEN_HEADER}: {token}\r\n\r\n"
        );
        let (status, _, body) = raw(connect, &request).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        let request = format!(
            "GET {SCENE_PATH} HTTP/1.1\r\nHost: {host}\r\n{OWNER_SECRET_HEADER}: {OWNER_SECRET}\r\n\r\n"
        );
        let (status, _, body) = raw(connect, &request).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        store.close().await;
    }

    /// The named window route constants and `/window/` surfaces the gate covers.
    fn window_route_paths() -> Vec<&'static str> {
        vec![
            "/window/status",
            "/window/secrets",
            "/window/teams",
            "/window/approvals",
            "/window/persist",
            "/window/notifications",
            "/window/audit",
            "/window/overview",
            "/window/usage",
            "/window/runs",
            "/window/subtasks",
            "/window/machine",
            "/window/checklist",
            "/window/team",
            "/window/team-audit",
            "/window/trace",
            "/window/trace/runs",
            crate::management::PATH,
            CANCEL_PATH,
            RENAME_PATH,
            crate::provider_config::PATH,
            crate::provider_config::MODELS_PATH,
            crate::provider_config::ROLES_PATH,
            crate::provider_config::KEYS_PATH,
            crate::provider_config::REQUIREMENT_PATH,
            crate::provider_grants::PATH,
            crate::privileges::PATH,
            crate::privileges::REVOKE_PATH,
            crate::packs::PATH,
            crate::model_choice::PATH,
            PROJECT_FIT_PATH,
            crate::collaboration::PATH,
            crate::collaboration::PEER_PATH,
            crate::connectors::PATH,
            crate::handoffs::PATH,
            crate::workspace::BOTS,
            crate::workspace::BOT_PERMISSIONS,
            crate::workspace::COMPUTER,
            crate::workspace::APPEARANCE,
            crate::workspace::BOT_WORKSPACE,
            crate::workspace::BOT_NETWORK,
            crate::workspace::SCHEDULES,
            crate::workspace::MESSAGES,
            crate::workspace::MESSAGES_READ,
            crate::workspace::RECENT_MESSAGES,
            crate::workspace::MESSAGE_THREADS,
            crate::workspace::MESSAGE_THREAD,
            crate::workspace::GROUPS,
            crate::workspace::VAULT,
            crate::workspace::TEAMS,
            crate::workspace::NETWORK,
            crate::workspace::UI_PREFERENCES,
            crate::profile::PATH,
            crate::routine::PATH,
            crate::board::PATH,
            crate::squad::PATH,
            crate::lab::PATH,
            crate::shared_workspace::PATH,
            crate::conversations::PATH,
            crate::conversations::ITEM_PREFIX,
            crate::deferred_panel::PATH,
            crate::memory_panel::PATH,
            crate::reviews::PATH,
            crate::limits::PATH,
        ]
    }

    #[test]
    fn every_listed_window_route_is_classified_for_the_gate() {
        for path in window_route_paths() {
            assert_eq!(
                route_class("GET", path, false),
                RouteClass::Window,
                "{path}"
            );
            assert_eq!(
                route_class("POST", path, false),
                RouteClass::Window,
                "{path}"
            );
        }
        // The broadcast routes are the explicit exception to the `/window/` prefix.
        for path in [
            SCENE_PATH,
            crate::management::VERIFY_PATH,
            crate::management::CLAIM_PATH,
        ] {
            assert_eq!(
                route_class("GET", path, false),
                RouteClass::Signed,
                "{path}"
            );
            assert_eq!(
                route_class("POST", path, false),
                RouteClass::Signed,
                "{path}"
            );
        }
        assert_eq!(route_class("GET", HEALTH_PATH, false), RouteClass::Public);
        assert_eq!(
            route_class("GET", crate::setup::PATH, false),
            RouteClass::Public
        );
        assert_eq!(
            route_class("POST", crate::setup::PATH, false),
            RouteClass::Public
        );
        assert_eq!(route_class("POST", CHAT_PATH, false), RouteClass::ApiKey);
        assert_eq!(route_class("GET", MODELS_PATH, false), RouteClass::ApiKey);
        assert_eq!(
            route_class("GET", "/admin/status", false),
            RouteClass::ApiKey
        );
        assert_eq!(
            route_class("POST", FEDERATION_PATH, false),
            RouteClass::Signed
        );
        assert_eq!(
            route_class("POST", &format!("{}hook", crate::hooks::PATH_PREFIX), false),
            RouteClass::Signed
        );
        // Default deny: an unknown route is a window route, even a GET, unless it is a static read
        // from a configured UI directory.
        assert_eq!(route_class("POST", "/new-route", false), RouteClass::Window);
        assert_eq!(route_class("GET", "/new-route", false), RouteClass::Window);
        assert_eq!(
            route_class("GET", "/window/anything-unlisted", false),
            RouteClass::Window
        );
        assert_eq!(route_class("GET", "/", true), RouteClass::Public);
        assert_eq!(
            route_class("GET", "/assets/app.js", true),
            RouteClass::Public
        );
        assert_eq!(route_class("GET", "/settings", true), RouteClass::Public);
        assert_eq!(route_class("POST", "/", true), RouteClass::Window);
        assert!(Options::default().owner_secret.is_none());
    }

    #[tokio::test]
    async fn every_listed_window_route_refuses_missing_or_wrong_credentials_and_foreign_headers() {
        let (address, _) = start_with(owner_options()).await;
        let origin = format!("http://{address}");
        let body = b"{}";
        for path in window_route_paths() {
            let cases = [
                (
                    owner_request_head(
                        &address.to_string(),
                        "POST",
                        path,
                        body.len(),
                        Some(&origin),
                        None,
                        Some("application/json"),
                    ),
                    "missing secret",
                ),
                (
                    owner_request_head(
                        &address.to_string(),
                        "POST",
                        path,
                        body.len(),
                        Some(&origin),
                        Some("wrong-secret"),
                        Some("application/json"),
                    ),
                    "wrong secret",
                ),
                (
                    owner_request_head(
                        "evil.example",
                        "POST",
                        path,
                        body.len(),
                        Some(&origin),
                        Some(OWNER_SECRET),
                        Some("application/json"),
                    ),
                    "foreign host",
                ),
                (
                    owner_request_head(
                        &address.to_string(),
                        "POST",
                        path,
                        body.len(),
                        Some("http://evil.example"),
                        Some(OWNER_SECRET),
                        Some("application/json"),
                    ),
                    "foreign origin",
                ),
                (
                    owner_request_head(
                        &address.to_string(),
                        "POST",
                        path,
                        body.len(),
                        None,
                        Some(OWNER_SECRET),
                        Some("application/json"),
                    ),
                    "missing origin",
                ),
            ];
            for (head, why) in cases {
                let (status, refused) = send(address, &head, body).await;
                assert_eq!(status, 403, "{path} ({why}): {refused}");
            }
        }
    }

    #[tokio::test]
    async fn window_headers_are_ignored_for_a_loopback_bearer_key_without_the_secret() {
        // Unit-level check of the shared helpers: the window-only headers are honoured only when
        // the per-launch secret is present, not merely because the peer is loopback with a valid
        // API key through a proxy.
        let headers = [
            "authorization: bearer test-token",
            "x-aerie-bot: Builder",
            "x-aerie-task: task-1",
            "x-aerie-conversation: conv-1",
            "x-aerie-model: pinned-model",
        ];
        let local_owner = loopback_owner(&headers, &owner_options(), peer());
        assert!(!local_owner);
        assert_eq!(named_bot(&headers, local_owner), None);
        assert_eq!(named_task(&headers, local_owner), None);
        assert_eq!(named_conversation(&headers, local_owner), None);

        // A model pin through the same proxy is ignored, so the configured provider answers
        // rather than the routed path the pin would have called.
        let mut fake = Fake::with_reply("unused");
        fake.forward = Some((
            "http://127.0.0.1:11434/v1".to_owned(),
            "provider-key".to_owned(),
        ));
        let caller = Caller {
            key_id: "test-token".to_owned(),
            user_id: "user-1".to_owned(),
            models: Vec::new(),
            machines: Vec::new(),
            project: None,
            admin: false,
        };
        let body = br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}]}"#;
        let destination =
            match destination(&fake, &caller, body, local_owner, Some("pinned-model"), &[]).await {
                Ok(destination) => destination,
                Err(_) => panic!("a remote pin was honoured through a loopback proxy"),
            };
        assert_eq!(destination.base_url, "http://127.0.0.1:11434/v1");

        let secret_header = format!("{OWNER_SECRET_HEADER}: {OWNER_SECRET}");
        let with_secret = [
            "authorization: bearer test-token",
            secret_header.as_str(),
            "x-aerie-bot: Builder",
        ];
        assert!(loopback_owner(&with_secret, &owner_options(), peer()));
    }

    #[tokio::test]
    async fn the_window_queue_fallback_requires_the_secret() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        fake.loopback = true;
        tokio::spawn(serve_listener(
            listener,
            Arc::new(fake),
            None,
            Arc::new(canonical_options(owner_options()).await.unwrap()),
        ));
        let body = br#"{"conversation":"conv-1","message":"hello"}"#;
        let (status, refused) =
            send(address, &head("POST", QUEUE_PATH, None, body.len()), body).await;
        assert_eq!(status, 401, "{refused}");
        let (status, answer) = send(
            address,
            &owner_head(address, "POST", QUEUE_PATH, body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "{answer}");
        store.close().await;
    }

    /// A listener over a store with an owner, for the window's read-only view.
    async fn window_listener() -> (aerie_store::Store, SocketAddr) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));
        (store, address)
    }

    #[tokio::test]
    async fn the_window_reads_a_surface_with_no_key_and_nothing_is_written() {
        // The window is not an administrator and holds no key, but the surfaces it draws are the
        // same reads the admin page draws (ADR 0032).
        let (store, address) = window_listener().await;
        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/teams", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert!(body["teams"].is_array(), "{body}");

        // The same answer as the admin route, so the two cannot disagree.
        let admin = crate::admin_api::route(store.pool(), crate::admin_api::TEAMS, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(body, admin.body);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_saves_and_reads_its_own_preferences() {
        let (store, address) = window_listener().await;
        let (status, fresh) = send(
            address,
            &owner_head(address, "GET", "/ui-preferences", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{fresh}");
        assert_eq!(fresh["reduced_motion"], serde_json::Value::Null);
        assert_eq!(fresh["settings_section"], 0);

        let body = serde_json::to_vec(&serde_json::json!({
            "reduced_motion": true,
            "settings_section": 3,
        }))
        .unwrap();
        let (status, saved) = send(
            address,
            &owner_head(address, "POST", "/ui-preferences", body.len()),
            &body,
        )
        .await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["reduced_motion"], true);
        assert_eq!(saved["settings_section"], 3);

        let (status, read) = send(
            address,
            &owner_head(address, "GET", "/ui-preferences", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(read["reduced_motion"], true);
        assert_eq!(read["settings_section"], 3);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_reads_the_notifications_a_desktop_rule_delivered() {
        // The desktop channel is a row and the window's read is the delivery (ADR 0034). This is the
        // whole path from the row to the answer the window draws.
        let (store, address) = window_listener().await;
        aerie_store::desktop_notifications::push(
            store.pool(),
            &aerie_store::desktop_notifications::New {
                event: "job.failed",
                severity: "warning",
                summary: "job.failed on m-1",
                ts: 1_700_000_000,
                link: None,
                rule: Some("ops"),
            },
        )
        .await
        .unwrap();

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/notifications", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let rows = body["notifications"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["event"], "job.failed");
        assert_eq!(rows[0]["summary"], "job.failed on m-1");
        assert_eq!(rows[0]["rule"], "ops");

        // A read is a read: a second call still sees the row, and nothing was pruned or marked.
        let (status, again) = send(
            address,
            &owner_head(address, "GET", "/window/notifications", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(again["notifications"].as_array().unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_reads_a_conversations_subtask_tree_with_redacted_summaries() {
        // The tree is a read on the window prefix: one row per subtask, with parent, depth, kind,
        // state, provider/model, tokens, cost, and a result. The input and answer are redacted and
        // clipped, because this is a tree to read, not a copy of what the child was given.
        let (store, address) = window_listener().await;
        let root = aerie_store::subtasks::start(
            store.pool(),
            &aerie_store::subtasks::New {
                kind: "summarize",
                input: "the token is sk-abcdefghijklmnopqrstuvwx and the rest is ordinary",
                parent_conversation: Some("conv-1"),
                parent_subtask: None,
                parent_model: Some("strong"),
                budget_micros: 0,
                output_schema: None,
            },
        )
        .await
        .unwrap();
        aerie_store::subtasks::finish(
            store.pool(),
            &root.id,
            "laptop",
            "small",
            "a short answer",
            12,
            3,
        )
        .await
        .unwrap();
        let child = aerie_store::subtasks::start(
            store.pool(),
            &aerie_store::subtasks::New {
                kind: "classify",
                input: "classify this",
                parent_conversation: Some("conv-1"),
                parent_subtask: Some(&root.id),
                parent_model: Some("strong"),
                budget_micros: 0,
                output_schema: None,
            },
        )
        .await
        .unwrap();
        aerie_store::subtasks::fail(store.pool(), &child.id, "the provider refused")
            .await
            .unwrap();

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/subtasks?conversation=conv-1", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let rows = body["subtasks"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let root_row = rows
            .iter()
            .find(|row| row["id"].as_str() == Some(root.id.as_str()))
            .expect("the root is in the tree");
        let child_row = rows
            .iter()
            .find(|row| row["id"].as_str() == Some(child.id.as_str()))
            .expect("the child is in the tree");
        assert_eq!(root_row["parent"], serde_json::Value::Null);
        assert_eq!(root_row["depth"], 0);
        assert_eq!(root_row["kind"], "summarize");
        assert_eq!(root_row["state"], "done");
        assert_eq!(root_row["provider"], "laptop");
        assert_eq!(root_row["model"], "small");
        assert_eq!(root_row["tokens"], 12);
        assert_eq!(root_row["cost_micros"], 3);
        assert_eq!(root_row["answer_summary"], "a short answer");
        let input = root_row["input_summary"].as_str().unwrap();
        assert!(!input.contains("sk-abcdefghijklmnopqrstuvwx"), "{input}");
        assert!(input.contains(aerie_core::redact::PLACEHOLDER), "{input}");
        assert_eq!(child_row["parent"], root.id);
        assert_eq!(child_row["depth"], 1);
        assert_eq!(child_row["state"], "failed");
        assert_eq!(child_row["result"], "the provider refused");

        // The conversation is required, and a name that is not there is a refused request rather
        // than an empty tree that looks like no work happened.
        let (status, _) = send(
            address,
            &owner_head(address, "GET", "/window/subtasks", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_reads_the_trace_after_an_id_and_refuses_a_bad_one() {
        // The route is a read of process state, not a store read, and `since` is the last event the
        // window drew. A malformed id is refused rather than silently treated as zero.
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let trace = crate::trace::TraceLog::with_capacity(16);
        let run = trace.start_run("bot-1");
        trace.model_asked(&run, "bot-1");
        trace.tool_started(&run, "bot-1", "read_file", "notes.txt");
        trace.tool_finished(&run, "bot-1", "read_file", "notes.txt", "allowed", "R0");
        trace.finish_run(&run, "bot-1");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        state.trace = Some(trace);
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let events = body["events"].as_array().unwrap();
        assert_eq!(events.len(), 5);
        assert_eq!(events[0]["kind"], "run.started");
        assert_eq!(events[2]["action"], "notes.txt");
        assert_eq!(body["truncated"], false);
        assert!(body["run_id"].is_null(), "the run finished: {body}");

        // Only what came after the id, in order.
        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace?since=3", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let events = body["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["id"], 4);
        assert_eq!(events[1]["id"], 5);
        assert_eq!(events[1]["kind"], "run.finished");

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace?since=not-a-number", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400, "{body}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_replays_one_persisted_run_oldest_first_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.db");
        let old_run;
        {
            let store = aerie_store::Store::open(&path).await.unwrap();
            let trace = crate::trace::TraceLog::persistent(store.pool().clone());
            let run = trace.start_run("bot-1");
            old_run = run.clone();
            trace.model_asked(&run, "bot-1");
            trace.model_delta(&run, "bot-1", "Hel");
            trace.model_delta(&run, "bot-1", "lo");
            trace.tool_started(&run, "bot-1", "read_file", "notes.txt");
            trace.tool_finished(&run, "bot-1", "read_file", "notes.txt", "allowed", "R0");
            trace.finish_run(&run, "bot-1");
            trace.flush().await;
            drop(trace);
            store.close().await;
        }

        // A new process opens the same store. Its live ring knows nothing of the old run, so the
        // replay route has to read the stored rows.
        let store = aerie_store::Store::open(&path).await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let trace = crate::trace::TraceLog::persistent(store.pool().clone());
        let new_run = trace.start_run("bot-1");
        assert_ne!(new_run, old_run, "a restart reused a persisted run id");
        trace.finish_run(&new_run, "bot-1");
        trace.flush().await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        state.trace = Some(trace);
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));

        let path = format!("/window/trace?run={old_run}");
        let (status, body) = send(address, &owner_head(address, "GET", &path, 0), b"").await;
        assert_eq!(status, 200, "{body}");
        let events = body["events"].as_array().unwrap();
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| event["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "run.started",
                "model.asked",
                "model.delta",
                "model.delta",
                "tool.started",
                "tool.finished",
                "run.finished"
            ]
        );
        assert!(events.iter().all(|event| event["run_id"] == old_run));
        assert_eq!(events[2]["text"], "Hel");
        assert_eq!(events[3]["text"], "lo");
        assert_eq!(events[5]["action"], "notes.txt");
        assert_eq!(events[5]["decision"], "allowed");
        assert!(events.iter().all(|event| event.get("result").is_none()));

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace?run=missing", 0),
            b"",
        )
        .await;
        assert_eq!(status, 404, "{body}");
        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace?run=", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400, "{body}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_lists_recent_stored_runs_newest_first_with_a_limit() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let trace = crate::trace::TraceLog::persistent(store.pool().clone());
        let first = trace.start_run("bot-a");
        trace.model_asked(&first, "bot-a");
        trace.finish_run(&first, "bot-a");
        let second = trace.start_run("bot-b");
        trace.model_asked(&second, "bot-b");
        trace.fail_run(&second, "bot-b");
        trace.flush().await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        state.trace = Some(trace);
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace/runs", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2, "{body}");
        assert_eq!(runs[0]["run_id"], second);
        assert_eq!(runs[0]["actor"], "bot-b");
        assert_eq!(runs[0]["state"], "failed");
        assert_eq!(runs[0]["event_count"], 3);
        assert!(runs[0]["first_ts"].as_i64().unwrap() <= runs[0]["last_ts"].as_i64().unwrap());
        assert_eq!(runs[1]["run_id"], first);
        assert_eq!(runs[1]["state"], "done");
        assert_eq!(runs[1]["event_count"], 3);

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace/runs?limit=1", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let limited = body["runs"].as_array().unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0]["run_id"], second);

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/trace/runs?limit=bad", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400, "{body}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_simple_window_path_streams_provider_deltas_into_the_trace() {
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let recorded = Arc::clone(&seen);
        tokio::spawn(async move {
            let (mut stream, _) = provider.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer).into_owned();
            let events = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{events}",
                events.len()
            );
            stream.write_all(answer.as_bytes()).await.unwrap();
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let trace = crate::trace::TraceLog::with_capacity(32);
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "unused".to_owned(),
            pool: None,
            endpoint: None,
            limit: None,
            forward: Some((
                format!("http://{provider_address}"),
                "the-hub-provider-key".to_owned(),
            )),
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: Some(trace.clone()),
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options {
                pass_through: true,
                owner_secret: Some(OWNER_SECRET.to_owned()),
                ..Options::default()
            }),
        ));

        let body = br#"{"model":"test-model","messages":[{"role":"user","content":"hi"}]}"#;
        let request = format!(
            "POST {CHAT_PATH} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\n\
             {OWNER_SECRET_HEADER}: {OWNER_SECRET}\r\nAuthorization: Bearer {GOOD_TOKEN}\r\n\
             Content-Type: application/json\r\nx-aerie-bot: Builder\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut full = request.into_bytes();
        full.extend_from_slice(body);
        let (status, _, answer) = raw(address, std::str::from_utf8(&full).unwrap()).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&answer));
        let parsed: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(parsed["choices"][0]["message"]["content"], "Hello");
        let provider_request = seen.lock().unwrap().clone();
        assert!(
            provider_request.contains(r#""stream":true"#),
            "the simple path did not ask the provider to stream: {provider_request}"
        );
        let events = trace.since(0).events;
        let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "run.started",
                "model.asked",
                "model.delta",
                "model.delta",
                "run.finished"
            ]
        );
        assert!(events.iter().all(|event| event.actor == "Builder"));
        assert_eq!(events[2].text, "Hel");
        assert_eq!(events[3].text, "lo");
    }

    #[tokio::test]
    async fn the_window_view_refuses_a_write_and_an_unknown_surface() {
        let (store, address) = window_listener().await;
        let (status, body) = send(
            address,
            &owner_head(address, "POST", "/window/teams", 0),
            b"",
        )
        .await;
        assert_eq!(status, 405, "{body}");

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/nonsense", 0),
            b"",
        )
        .await;
        assert_eq!(status, 404, "{body}");

        // A name is one segment, so the prefix cannot be used to reach a route it does not name.
        let (status, _) = send(
            address,
            &owner_head(address, "GET", "/window/../v1/models", 0),
            b"",
        )
        .await;
        assert_eq!(status, 404);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_runs_route_is_gated_and_groups_by_run() {
        let (store, address) = window_listener().await;
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap();
        let owner_id = owner.user_id.to_string();
        let now = aerie_core::now_unix();
        // One run with two calls, one call with no run, and one call still running.
        for (run_id, started_at, status, input, cost) in [
            (Some("run-1"), now - 20, "done", 100_i64, 10_i64),
            (Some("run-1"), now - 19, "done", 200, 20),
            (None, now - 18, "done", 30, 0),
        ] {
            let event = aerie_store::usage_events::New {
                run_id,
                task_id: None,
                conversation_id: None,
                bot_id: Some("bot-1"),
                user_id: Some(&owner_id),
                project_id: Some("acme"),
                provider_id: Some("provider-1"),
                provider: "main",
                model: "qwen",
                kind: "chat",
                input_tokens: input,
                output_tokens: 1,
                cost_micros: cost,
                estimated: cost == 0,
                started_at,
                finished_at: Some(started_at + 1),
                status,
            };
            aerie_store::usage_events::record(store.pool(), &event)
                .await
                .unwrap();
        }
        let running = aerie_store::usage_events::New {
            run_id: Some("run-2"),
            task_id: None,
            conversation_id: None,
            bot_id: Some("bot-1"),
            user_id: Some(&owner_id),
            project_id: None,
            provider_id: None,
            provider: "main",
            model: "qwen",
            kind: "chat",
            input_tokens: 1_000,
            output_tokens: 0,
            cost_micros: 0,
            estimated: true,
            started_at: now - 2,
            finished_at: None,
            status: "running",
        };
        aerie_store::usage_events::record(store.pool(), &running)
            .await
            .unwrap();

        // The route does not exist until the manager enables the dashboard, like the overview.
        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/runs?range=24h", 0),
            b"",
        )
        .await;
        assert_eq!(status, 404, "{body}");

        aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::DashboardOn,
            None,
            &owner_id,
        )
        .await
        .unwrap();

        // The two attention counts come from the queue and the approvals tables.
        aerie_store::message_queue::enqueue(store.pool(), "conv-1", &owner_id, "waiting")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        aerie_store::approvals::issue(
            store.pool(),
            &aerie_store::MasterKey::from_bytes([7u8; 32]),
            "m-1",
            "abc",
            &owner_id,
            300,
        )
        .await
        .unwrap();

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/overview?range=24h", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["queue_depth"], 1, "{body}");
        assert_eq!(body["approvals_pending"], 1, "{body}");
        assert_eq!(body["active"].as_array().unwrap().len(), 1);
        assert_eq!(body["active"][0]["run_id"], "run-2");

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/runs?range=24h", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 3, "{body}");
        let run = runs.iter().find(|run| run["run_id"] == "run-1").unwrap();
        assert_eq!(run["calls"], 2);
        assert_eq!(run["input_tokens"], 300);
        assert_eq!(run["status"], "done");
        assert_eq!(run["synthetic"], false);
        let single = runs.iter().find(|run| run["synthetic"] == true).unwrap();
        assert_eq!(single["calls"], 1);
        assert_eq!(single["unpriced"], true);
        let running = runs.iter().find(|run| run["run_id"] == "run-2").unwrap();
        assert_eq!(running["status"], "running");
        assert!(running["finished_at"].is_null());

        // A range that is not one the dashboard serves is refused, not guessed.
        let (status, _) = send(
            address,
            &owner_head(address, "GET", "/window/runs?range=30m", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400);
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_team_route_is_gated_and_lists_team_spend_without_tokens() {
        let (store, address) = window_listener().await;
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap();
        let owner_id = owner.user_id.to_string();
        let bob = aerie_store::users::create(
            store.pool(),
            "bob",
            "another long password",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner_id)
            .await
            .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &bob.id, "active")
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "release")
            .await
            .unwrap();
        let (_invitation, token) = aerie_store::teams::invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            &project.id,
            "",
            &owner_id,
            3600,
        )
        .await
        .unwrap();
        let now = aerie_core::now_unix();
        for (user_id, cost) in [(&owner_id, 40_i64), (&bob.id, 60_i64)] {
            let event = aerie_store::usage_events::New {
                run_id: Some("run-team"),
                task_id: None,
                conversation_id: None,
                bot_id: Some("bot-1"),
                user_id: Some(user_id),
                project_id: None,
                provider_id: None,
                provider: "main",
                model: "qwen",
                kind: "chat",
                input_tokens: 100,
                output_tokens: 10,
                cost_micros: cost,
                estimated: false,
                started_at: now - 10,
                finished_at: Some(now - 9),
                status: "done",
            };
            aerie_store::usage_events::record(store.pool(), &event)
                .await
                .unwrap();
        }

        // The route does not exist until the manager enables the dashboard.
        let (status, _) = send(
            address,
            &owner_head(address, "GET", "/window/team?range=24h", 0),
            b"",
        )
        .await;
        assert_eq!(status, 404);

        aerie_store::management::change(
            store.pool(),
            aerie_store::management::Action::DashboardOn,
            None,
            &owner_id,
        )
        .await
        .unwrap();

        let (status, body) = send(
            address,
            &owner_head(address, "GET", "/window/team?range=24h", 0),
            b"",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["range"], "24h");
        assert_eq!(body["totals"]["calls"], 2);
        assert_eq!(body["totals"]["cost_micros"], 100);
        let teams = body["teams"].as_array().unwrap();
        assert_eq!(teams.len(), 1);
        let team_row = &teams[0];
        assert_eq!(team_row["name"], "Lab");
        assert_eq!(team_row["per_person"], true);
        let members = team_row["members"].as_array().unwrap();
        let bob_row = members
            .iter()
            .find(|member| member["name"] == "bob")
            .expect("bob is listed");
        assert_eq!(bob_row["status"], "active");
        assert_eq!(bob_row["spend"]["calls"], 1);
        assert_eq!(bob_row["spend"]["cost_micros"], 60);
        let owner_row = members
            .iter()
            .find(|member| member["name"] == "owner")
            .expect("the owner is listed");
        assert_eq!(owner_row["spend"]["cost_micros"], 40);
        let bindings = team_row["bindings"].as_array().unwrap();
        assert!(bindings.iter().any(|binding| {
            binding["role"] == "team_owner"
                && binding["scope_type"] == "team"
                && binding["scope_name"] == "Lab"
        }));
        let invitations = team_row["invitations"].as_array().unwrap();
        assert_eq!(invitations.len(), 1);
        assert_eq!(invitations[0]["role"], "reviewer");
        assert_eq!(invitations[0]["scope_name"], "release");
        assert_eq!(invitations[0]["accepted"], false);
        let text = body.to_string();
        assert!(!text.contains(&token), "the team route held the token");
        assert!(!text.contains(&aerie_core::hash::sha256_hex(token.as_bytes())));
        // The range gate is the same one the usage routes use.
        let (status, _) = send(
            address,
            &owner_head(address, "GET", "/window/team?range=30m", 0),
            b"",
        )
        .await;
        assert_eq!(status, 400);
        store.close().await;
    }

    #[tokio::test]
    async fn team_spend_is_aggregate_only_without_a_bound_role_grant() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner_id = owner.user_id.to_string();
        let bob = aerie_store::users::create(
            store.pool(),
            "bob",
            "another long password",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner_id)
            .await
            .unwrap();
        let bob_member = aerie_store::teams::add_member(store.pool(), &team, &bob.id, "active")
            .await
            .unwrap();
        let now = aerie_core::now_unix();
        for (user_id, cost) in [(&owner_id, 40_i64), (&bob.id, 60_i64)] {
            let event = aerie_store::usage_events::New {
                run_id: Some("run-team"),
                task_id: None,
                conversation_id: None,
                bot_id: Some("bot-1"),
                user_id: Some(user_id),
                project_id: None,
                provider_id: None,
                provider: "main",
                model: "qwen",
                kind: "chat",
                input_tokens: 100,
                output_tokens: 10,
                cost_micros: cost,
                estimated: false,
                started_at: now - 10,
                finished_at: Some(now - 9),
                status: "done",
            };
            aerie_store::usage_events::record(store.pool(), &event)
                .await
                .unwrap();
        }

        // Bob is a member with no binding: the range aggregate is returned, and no member has spend.
        let read = team_read(store.pool(), &bob.id, "24h", now - 3_600, now)
            .await
            .unwrap();
        assert_eq!(read["totals"]["calls"], 2);
        assert_eq!(read["totals"]["cost_micros"], 100);
        assert_eq!(read["teams"][0]["per_person"], false);
        for member in read["teams"][0]["members"].as_array().unwrap() {
            assert!(member.get("spend").is_none(), "{member}");
        }

        // A role carrying usage.read still grants nothing until it is bound on the team.
        sqlx::query("UPDATE roles SET permissions_json = $1 WHERE id = 'role-reviewer'")
            .bind(r#"["evidence.read","review.sign","usage.read"]"#)
            .execute(store.pool())
            .await
            .unwrap();
        let read = team_read(store.pool(), &bob.id, "24h", now - 3_600, now)
            .await
            .unwrap();
        assert_eq!(read["teams"][0]["per_person"], false);

        aerie_store::teams::bind(
            store.pool(),
            &team,
            &bob_member,
            "reviewer",
            "team",
            &team,
            &owner_id,
        )
        .await
        .unwrap();
        let read = team_read(store.pool(), &bob.id, "24h", now - 3_600, now)
            .await
            .unwrap();
        assert_eq!(read["teams"][0]["per_person"], true);
        let bob_row = read["teams"][0]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["name"] == "bob")
            .unwrap();
        assert_eq!(bob_row["spend"]["cost_micros"], 60);
        store.close().await;
    }

    #[tokio::test]
    async fn a_usage_call_moves_one_row_from_running_to_done_or_failed() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let call = UsageCall::begin(
            store.pool(),
            "owner",
            Some("bot-1"),
            Some("acme"),
            None,
            "main",
            "qwen",
            "chat",
            "run-done",
            100,
        )
        .await;
        let active = aerie_store::usage_events::active(store.pool())
            .await
            .unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].run_id.as_deref(), Some("run-done"));
        assert_eq!(active[0].input_tokens, 100);
        assert!(active[0].estimated);
        assert_eq!(active[0].project_id.as_deref(), Some("acme"));

        call.finish(
            store.pool(),
            aerie_llm::TokenUsage {
                input_tokens: 120,
                output_tokens: 30,
            },
            "done",
        )
        .await;
        assert!(
            aerie_store::usage_events::active(store.pool())
                .await
                .unwrap()
                .is_empty()
        );
        let rows = aerie_store::usage_events::for_run(store.pool(), "run-done")
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "the estimate is replaced, not added to");
        assert_eq!(rows[0].status, "done");
        assert_eq!(rows[0].input_tokens, 120);
        assert_eq!(rows[0].output_tokens, 30);
        assert_eq!(rows[0].bot_id.as_deref(), Some("bot-1"));

        let failed = UsageCall::begin(
            store.pool(),
            "owner",
            Some("bot-1"),
            None,
            None,
            "main",
            "qwen",
            "chat",
            "run-failed",
            50,
        )
        .await;
        failed.finish_without_report(store.pool(), "failed").await;
        let rows = aerie_store::usage_events::for_run(store.pool(), "run-failed")
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "a failed call keeps its row");
        assert_eq!(rows[0].status, "failed");
        assert_eq!(rows[0].input_tokens, 50, "the estimate stays");
        assert!(rows[0].estimated);
        store.close().await;
    }

    #[test]
    fn the_window_view_is_loopback_only() {
        // The refusal is the peer address, and it happens before the store is touched, so a remote
        // caller cannot read the fleet or the live trace through the window's prefix.
        let remote: SocketAddr = "192.0.2.10:40000".parse().unwrap();
        let fake = Fake::with_reply("unused");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let response = runtime.block_on(window_view(&fake, "status", "", remote));
        assert_eq!(response.status, 403);
        let response = runtime.block_on(window_view(&fake, "trace", "", remote));
        assert_eq!(response.status, 403);
    }

    #[tokio::test]
    async fn the_window_stops_the_current_turn_and_a_named_one() {
        // The stop is a loopback write with no key and no tool: it reads the owner the window
        // already is, and sets the token the loop published for the turn.
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let cancels = crate::cancel::Cancels::new();
        let token = crate::cancel::Cancel::new();
        cancels.register("run-7", token.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = Fake::with_reply("unused");
        state.pool = Some(store.pool().clone());
        state.loopback = true;
        state.cancels = Some(cancels);
        let options = Arc::new(canonical_options(owner_options()).await.unwrap());
        tokio::spawn(serve_listener(listener, Arc::new(state), None, options));

        // An empty body means the current turn.
        let (status, body) = send(address, &owner_head(address, "POST", CANCEL_PATH, 0), b"").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["cancelled"], true);
        assert_eq!(body["run_id"], "run-7");
        assert!(token.is_cancelled());

        // Naming the run that already ran is not a stop of the next one.
        let unknown = br#"{"run_id":"nope"}"#;
        let (status, body) = send(
            address,
            &owner_head(address, "POST", CANCEL_PATH, unknown.len()),
            unknown,
        )
        .await;
        assert_eq!(status, 404, "{body}");

        // A read is not a stop.
        let (status, body) = send(address, &owner_head(address, "GET", CANCEL_PATH, 0), b"").await;
        assert_eq!(status, 405, "{body}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_stop_is_loopback_and_owner_only() {
        // A remote peer is refused before the registry is read, and a hub with no owner has nobody
        // whose stop could be attributed, so it is refused too.
        let remote: SocketAddr = "192.0.2.10:40000".parse().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.cancels = Some(crate::cancel::Cancels::new());
        let response = cancel_turn(&fake, b"", 0, remote).await;
        assert_eq!(response.status, 403);

        let response = cancel_turn(&fake, b"", 0, peer()).await;
        assert_eq!(
            response.status, 403,
            "a hub with no owner cannot be stopped by a loopback peer"
        );

        // With an owner but no turn, the answer is that nothing is running.
        let mut owned = Fake::with_reply("unused");
        owned.loopback = true;
        let response = cancel_turn(&owned, b"", 0, peer()).await;
        assert_eq!(response.status, 404);
    }

    #[test]
    fn a_stop_target_is_the_current_turn_unless_a_run_is_named() {
        assert_eq!(stop_target(b"").unwrap(), None);
        assert_eq!(stop_target(b"  \r\n").unwrap(), None);
        assert_eq!(stop_target(b"{}").unwrap(), None);
        assert_eq!(
            stop_target(br#"{"run_id":"run-3"}"#).unwrap(),
            Some("run-3".to_owned())
        );
        assert_eq!(
            stop_target(br#"{"run_id":"  "}"#).unwrap(),
            None,
            "an empty name means the current turn"
        );
        assert!(stop_target(b"not json").is_err());
        assert!(stop_target(br#"{"run_id":3}"#).is_err());
    }

    #[tokio::test]
    async fn a_request_without_a_key_is_refused() {
        // The same refusal as before the loopback trust existed, because this fake has no owner
        // to attribute a local request to.
        let (address, _) = start().await;
        let (status, body) = send(address, &head("POST", CHAT_PATH, None, BODY.len()), BODY).await;
        assert_eq!(status, 401);
        assert_eq!(body["error"]["type"], "aerie_error");
        assert_eq!(body["error"]["code"], "invalidapikey");
    }

    #[tokio::test]
    async fn a_wrong_method_is_refused() {
        let (address, _) = start().await;
        let (status, body) =
            send(address, &head("GET", CHAT_PATH, Some("test-token"), 0), b"").await;
        assert_eq!(status, 405);
        assert_eq!(body["error"]["code"], "methodnotallowed");
    }

    #[tokio::test]
    async fn a_body_over_the_limit_is_refused() {
        let (address, _) = start().await;
        let head = head("POST", CHAT_PATH, Some("test-token"), MAX_BODY_BYTES + 1);
        let (status, body) = send(address, &head, b"").await;
        assert_eq!(status, 413);
        assert_eq!(body["error"]["code"], "payloadtoolarge");
    }

    #[tokio::test]
    async fn an_embedding_request_without_a_key_is_refused() {
        let (address, _) = start().await;
        let body = br#"{"model":"ignored","input":"hello"}"#;
        let (status, body) = send(
            address,
            &head("POST", EMBEDDINGS_PATH, None, body.len()),
            body,
        )
        .await;
        assert_eq!(status, 401);
        assert_eq!(body["error"]["type"], "aerie_error");
        assert_eq!(body["error"]["code"], "invalidapikey");
    }

    #[tokio::test]
    async fn a_good_embedding_request_returns_one_vector_per_input() {
        let (address, _) = start().await;
        let body = br#"{"model":"ignored","input":["alpha","beta","gamma"]}"#;
        let (status, body) = send(
            address,
            &head("POST", EMBEDDINGS_PATH, Some("test-token"), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["object"], "list");
        assert_eq!(body["model"], "test-model");
        let data = body["data"].as_array().unwrap();
        assert_eq!(data.len(), 3);
        for (index, item) in data.iter().enumerate() {
            assert_eq!(item["object"], "embedding");
            assert_eq!(item["index"], index);
            assert!(item["embedding"].is_array());
        }
    }

    #[tokio::test]
    async fn a_pass_through_needs_a_provider() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake::with_reply("the reply"));
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 500);
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("no model provider"), "{message}");
    }

    #[tokio::test]
    async fn the_privilege_card_is_read_and_answered_on_loopback_only() {
        // The card is the one place a grant is given (ADR 0044). It reads what is waiting, answers
        // with one of four words, and never runs anything itself.
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(fake);
        let options = canonical_options(owner_options()).await.unwrap();
        tokio::spawn(serve_listener(
            listener,
            std::sync::Arc::clone(&state),
            None,
            std::sync::Arc::new(options.clone()),
        ));

        let (status, listed) = send(
            address,
            &owner_head(address, "GET", crate::privileges::PATH, 0),
            &[],
        )
        .await;
        assert_eq!(status, 200, "{listed}");
        assert!(listed["pending"].as_array().unwrap().is_empty());

        // A request that is waiting, written the way the tool loop writes one.
        let action = serde_json::json!({ "argv": ["cargo", "test"] });
        let id = aerie_store::privileges::request(store.pool(), "Aerie", "run", &action)
            .await
            .unwrap();
        let (status, waiting) = send(
            address,
            &owner_head(address, "GET", crate::privileges::PATH, 0),
            &[],
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(waiting["pending"].as_array().unwrap().len(), 1);
        assert_eq!(waiting["pending"][0]["action"]["argv"][1], "test");

        let body =
            serde_json::to_vec(&serde_json::json!({ "id": id, "answer": "allow-always" })).unwrap();
        let (status, answered) = send(
            address,
            &owner_head(address, "POST", crate::privileges::PATH, body.len()),
            &body,
        )
        .await;
        assert_eq!(status, 200, "{answered}");
        assert!(answered["pending"].as_array().unwrap().is_empty());
        assert_eq!(answered["standing"][0]["scope"], "always");
        store.close().await;
    }

    #[test]
    fn a_conversation_is_read_only_from_a_shape_the_loop_can_continue() {
        // A request this does not understand is a request the loop cannot carry on, so it says so and
        // the caller forwards it unchanged. Guessing here would send a conversation the model never
        // had.
        let body = serde_json::json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "be terse"},
                {"role": "user", "content": "hello"},
                {"role": "assistant", "content": "hi"},
            ]
        });
        let read = messages_of(serde_json::to_vec(&body).unwrap().as_slice())
            .expect("a conversation of three roles");
        assert_eq!(read.len(), 3);
        assert!(matches!(read[0], aerie_llm::ChatMessage::System { .. }));
        assert!(matches!(read[1], aerie_llm::ChatMessage::User { .. }));
        assert!(matches!(read[2], aerie_llm::ChatMessage::Assistant { .. }));

        assert!(
            messages_of(
                br#"{"messages":[{"role":"user","content":[{"type":"text","text":"inspect"}]}]}"#
            )
            .is_none()
        );
        // No messages, a role the loop has no place for, or a body that is not JSON: forwarded.
        assert!(messages_of(br#"{"model":"m","messages":[]}"#).is_none());
        assert!(messages_of(br#"{"messages":[{"role":"tool","content":"x"}]}"#).is_none());
        assert!(messages_of(b"not json").is_none());
        assert!(messages_of(br#"{"model":"m"}"#).is_none());
    }

    #[test]
    fn the_bot_a_message_is_for_travels_in_a_header_of_its_own() {
        // The body's shape is OpenAI's and has no room for a bot, so the name is a header — the same
        // choice the model pin made. It is read by the hub and never forwarded to a provider.
        assert_eq!(BOT_HEADER, "x-aerie-bot");
        assert_eq!(TOOL_TIMEOUT_SECS, 120);
    }

    #[test]
    fn a_remote_peer_cannot_name_a_bot_to_drive_the_tool_loop() {
        // ADR 0044: the header is honoured only from loopback. Before the fix it was read
        // unconditionally, and its value became the Gate subject, so a `serve --pass-through
        // --bind <non-loopback>` listener let any key name any bot and drive tools as it. The
        // remote answer is None, which is what sends the request down plain pass-through.
        let headers = ["content-type: application/json", "x-aerie-bot: Builder"];
        assert_eq!(
            named_bot(&headers, false),
            None,
            "a remote peer names nobody"
        );
        assert_eq!(
            named_bot(&headers, true).as_deref(),
            Some("Builder"),
            "the window on this machine still names its bot"
        );
        assert_eq!(named_bot(&[], true), None);
        assert_eq!(named_bot(&["x-aerie-bot: "], true), None);
    }

    #[tokio::test]
    async fn a_pass_through_request_reaches_the_provider_unchanged() {
        // A provider that records what it was sent and answers with its own body.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let recorded = Arc::clone(&seen);
        tokio::spawn(async move {
            let (mut stream, _) = provider.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer).into_owned();
            let body = r#"{"id":"provider-1","choices":[{"index":0,"message":{"role":"assistant","content":"from the provider"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the planner reply".to_owned(),
            pool: None,
            endpoint: None,
            limit: None,
            forward: Some((
                format!("http://{provider_address}"),
                "the-hub-provider-key".to_owned(),
            )),
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        let plain = br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}]}"#;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), plain.len()),
            plain,
        )
        .await;
        assert_eq!(status, 200, "the provider's status is passed through");
        assert_eq!(body["id"], "provider-1");
        assert_eq!(
            body["choices"][0]["message"]["content"],
            "from the provider"
        );

        let request = seen.lock().unwrap().clone();
        // The whole line, because a substring assertion cannot tell `Authorization: Bearer k` from
        // `Authorization: Authorization: Bearer k` — which is what the provider was sent.
        assert!(
            request
                .lines()
                .any(|line| line.trim_end() == "Authorization: Bearer the-hub-provider-key"),
            "the provider sees one Authorization header with the hub's key: {request}"
        );
        assert!(
            !request.contains("Authorization: Authorization"),
            "the header name must not be in the value: {request}"
        );
        assert!(
            !request.contains(GOOD_TOKEN),
            "the client's key must not reach the provider: {request}"
        );
        assert!(
            request.contains(r#""content":"hi""#),
            "the client's body goes unchanged: {request}"
        );
        // A named model is forwarded as it is: the provider is the authority on its own model names,
        // and a hub that substituted one would answer under a name the client did not ask for.
        assert!(
            request.contains(r#""model":"ignored""#),
            "the client's model name did not reach the provider: {request}"
        );
        assert!(
            !request.contains(r#""stream""#),
            "a request that does not stream is not made to: {request}"
        );
    }

    #[tokio::test]
    async fn a_message_sent_during_a_turn_waits_in_the_queue_it_named() {
        // The window's second message: it goes to the queue, is listed, can be steered, and can be
        // taken back. The route is the part that has to agree with the store about ordering.
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        tokio::spawn(serve_listener(
            listener,
            std::sync::Arc::new(fake),
            None,
            std::sync::Arc::new(canonical_options(Options::default()).await.unwrap()),
        ));

        // The fake state answers `GOOD_TOKEN` and attributes the caller to its own account, which
        // is what the route needs: authentication is the chat route's, and the queue does not care
        // which account's identifier it stores.
        let body = br#"{"conversation":"conv-1","message":"and check the logs"}"#;
        let (status, answer) = send(
            address,
            &head("POST", QUEUE_PATH, Some(GOOD_TOKEN), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "{answer}");
        let id = answer["id"].as_str().unwrap().to_owned();
        assert_eq!(answer["waiting"], 1);

        // The listing names what is waiting, and a second message adds to it.
        let second = br#"{"conversation":"conv-1","message":"then stop"}"#;
        send(
            address,
            &head("POST", QUEUE_PATH, Some(GOOD_TOKEN), second.len()),
            second,
        )
        .await;
        let (status, listed) = send(
            address,
            &head("GET", "/v1/queue?conversation=conv-1", Some(GOOD_TOKEN), 0),
            &[],
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(listed["waiting"], 2);

        // Steering one is a state change the queue reports.
        let steer = format!(r#"{{"conversation":"conv-1","action":"steer","id":"{id}"}}"#);
        let (status, _) = send(
            address,
            &head(
                "POST",
                &format!("{QUEUE_ITEM_PREFIX}{id}"),
                Some(GOOD_TOKEN),
                steer.len(),
            ),
            steer.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let (_, listed) = send(
            address,
            &head("GET", "/v1/queue?conversation=conv-1", Some(GOOD_TOKEN), 0),
            &[],
        )
        .await;
        assert!(
            listed["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["state"] == "steering"),
            "{listed}"
        );

        // A refusal is the store's sentence, not a 500: an unknown action names the two that work.
        let bad = format!(r#"{{"conversation":"conv-1","action":"pause","id":"{id}"}}"#);
        let (status, refused) = send(
            address,
            &head(
                "POST",
                &format!("{QUEUE_ITEM_PREFIX}{id}"),
                Some(GOOD_TOKEN),
                bad.len(),
            ),
            bad.as_bytes(),
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("steer or cancel")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_window_reads_and_changes_the_installation_provider() {
        // The settings surface: the window shows what is stored, replaces the key, and moves the
        // endpoint. The write is a loopback one, so a peer that is not on this machine cannot do it.
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        // The key the route seals a credential with: the file method, because a test has no
        // platform credential store to put one in.
        aerie_store::secret_store::MasterKey::from_bytes([41u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut fake = Fake::with_reply("unused");
        fake.pool = Some(store.pool().clone());
        let state = std::sync::Arc::new(fake);
        let options = canonical_options(Options {
            data_dir: Some(dir.path().to_path_buf()),
            owner_secret: Some(OWNER_SECRET.to_owned()),
            ..Options::default()
        })
        .await
        .unwrap();
        tokio::spawn(serve_listener(
            listener,
            std::sync::Arc::clone(&state),
            None,
            std::sync::Arc::new(options.clone()),
        ));

        // Nothing is stored yet, and the read says so with an empty list rather than a refusal.
        let (status, listed) = send(
            address,
            &owner_head(address, "GET", crate::provider_config::PATH, 0),
            &[],
        )
        .await;
        assert_eq!(status, 200, "{listed}");
        assert_eq!(listed["providers"].as_array().unwrap().len(), 0);

        let save = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": "https://example.test/v1",
            "models": ["model-a"],
            "api_key": "sk-typed-in-the-window",
        }))
        .unwrap();
        let (status, saved) = send(
            address,
            &owner_head(address, "POST", crate::provider_config::PATH, save.len()),
            &save,
        )
        .await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["providers"][0]["name"], "default");
        assert_eq!(saved["providers"][0]["enabled"], true);
        // The answer proves the key was stored without ever carrying it.
        assert_eq!(saved["providers"][0]["has_key"], true);
        assert!(!saved.to_string().contains("sk-typed-in-the-window"));

        // A second same-host save that names no key keeps the one that is stored, which is what
        // lets a person correct a path or model list without hunting for the key first. Moving to
        // another host without the key is refused (ADR 0070).
        let same_host = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": "https://example.test/v2",
            "models": ["model-b"],
        }))
        .unwrap();
        let (status, same_host_answer) = send(
            address,
            &owner_head(
                address,
                "POST",
                crate::provider_config::PATH,
                same_host.len(),
            ),
            &same_host,
        )
        .await;
        assert_eq!(status, 200, "{same_host_answer}");
        assert_eq!(
            same_host_answer["providers"][0]["base_url"],
            "https://example.test/v2"
        );
        assert_eq!(same_host_answer["providers"][0]["models"][0], "model-b");
        assert_eq!(same_host_answer["providers"][0]["has_key"], true);
        let moved = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": "https://other.test/v1",
            "models": ["model-b"],
        }))
        .unwrap();
        let (status, refused_move) = send(
            address,
            &owner_head(address, "POST", crate::provider_config::PATH, moved.len()),
            &moved,
        )
        .await;
        assert_eq!(status, 400, "{refused_move}");
        assert!(
            refused_move["error"]["message"]
                .as_str()
                .unwrap()
                .contains("host"),
            "{refused_move}"
        );
        let moved_with_key = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": "https://other.test/v1",
            "models": ["model-b"],
            "api_key": "sk-typed-again",
        }))
        .unwrap();
        let (status, moved_answer) = send(
            address,
            &owner_head(
                address,
                "POST",
                crate::provider_config::PATH,
                moved_with_key.len(),
            ),
            &moved_with_key,
        )
        .await;
        assert_eq!(status, 200, "{moved_answer}");
        assert_eq!(
            moved_answer["providers"][0]["base_url"],
            "https://other.test/v1"
        );
        assert_eq!(moved_answer["providers"][0]["has_key"], true);
        // Saving a provider is choosing it: the answer says which one this installation answers
        // with, so a window opening afresh can show it instead of an empty form.
        assert_eq!(moved_answer["active"], "default");
        assert_eq!(moved_answer["providers"][0]["active"], true);

        // A pasted endpoint that already ends in the path the client appends is cut back to the
        // base, because a stored URL that asks for `/chat/completions/chat/completions` is a 404
        // that reads like the provider is down.
        let pasted = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": "https://other.test/v1/chat/completions",
            "models": ["model-b"],
        }))
        .unwrap();
        let (status, cut) = send(
            address,
            &owner_head(address, "POST", crate::provider_config::PATH, pasted.len()),
            &pasted,
        )
        .await;
        assert_eq!(status, 200, "{cut}");
        assert_eq!(cut["providers"][0]["base_url"], "https://other.test/v1");

        // A remote endpoint with no key is refused with the chat path's own sentence, and the
        // stored row is unchanged.
        let empty = serde_json::to_vec(&serde_json::json!({
            "name": "second",
            "base_url": "https://third.test/v1",
            "models": ["model-a"],
        }))
        .unwrap();
        let (status, refused) = send(
            address,
            &owner_head(address, "POST", crate::provider_config::PATH, empty.len()),
            &empty,
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("needs a key"),
            "{refused}"
        );
        let (_, after) = send(
            address,
            &owner_head(address, "GET", crate::provider_config::PATH, 0),
            &[],
        )
        .await;
        assert_eq!(after["providers"].as_array().unwrap().len(), 1);

        // The latency ceiling lives on the provider page's requirement route and is read back
        // through both that route and the provider list.
        let ceiling = serde_json::to_vec(&serde_json::json!({ "max_latency": "fast" })).unwrap();
        let (status, changed) = send(
            address,
            &owner_head(
                address,
                "POST",
                crate::provider_config::REQUIREMENT_PATH,
                ceiling.len(),
            ),
            &ceiling,
        )
        .await;
        assert_eq!(status, 200, "{changed}");
        assert_eq!(changed["max_latency"], "fast");
        let (status, read) = send(
            address,
            &owner_head(address, "GET", crate::provider_config::REQUIREMENT_PATH, 0),
            &[],
        )
        .await;
        assert_eq!(status, 200, "{read}");
        assert_eq!(read["requirement"]["max_latency"], "fast");
        let (_, listed) = send(
            address,
            &owner_head(address, "GET", crate::provider_config::PATH, 0),
            &[],
        )
        .await;
        assert_eq!(listed["requirement"]["max_latency"], "fast");
        let bad = serde_json::to_vec(&serde_json::json!({ "max_latency": "sloth" })).unwrap();
        let (status, refused) = send(
            address,
            &owner_head(
                address,
                "POST",
                crate::provider_config::REQUIREMENT_PATH,
                bad.len(),
            ),
            &bad,
        )
        .await;
        assert_eq!(status, 400, "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not a latency class"),
            "{refused}"
        );

        // The route is a write on this machine only: rename has the same rule. The peer is what
        // the listener would have seen, so the rule is checked here and not over the network.
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: hub\r\n\r\n",
            crate::provider_config::PATH
        );
        let remote: SocketAddr = "203.0.113.9:4100".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:8790".parse().unwrap();
        let refused = handle(&*state, request.as_bytes(), &options, remote, local).await;
        assert_eq!(refused.status, 403);
        store.close().await;
    }

    #[tokio::test]
    async fn an_auto_pass_through_routes_and_forwards_to_the_provider_it_chose() {
        // The provider stands in for the model server: it records what it was asked and answers.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let recorded = Arc::clone(&seen);
        tokio::spawn(async move {
            let (mut stream, _) = provider.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer).into_owned();
            let body = r#"{"id":"routed-1","choices":[{"index":0,"message":{"role":"assistant","content":"from the routed provider"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });

        // A store with the installation's own provider row, and the master key that opens it.
        let dir = tempfile::tempdir().unwrap();
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let user = owner.user_id.to_string();
        aerie_store::secret_store::MasterKey::from_bytes([41u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let sealer = aerie_store::secret_store::SecretStore::new(
            &aerie_store::secret_store::MasterKey::from_bytes([41u8; 32]),
        )
        .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&user),
            "laptop",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &format!("http://{provider_address}"),
            &sealer.seal("the-routed-key").unwrap(),
            &["llama".to_owned()],
        )
        .await
        .unwrap();
        let issued = aerie_store::api_keys::issue_with(store.pool(), &user, "window", false)
            .await
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hub = std::sync::Arc::new(Hub::new(
            store.pool().clone(),
            None,
            0,
            Some(dir.path().to_path_buf()),
        ));
        tokio::spawn(serve_listener(
            listener,
            hub,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        // The window's own request: `auto`, because it does not know which model will answer.
        let body =
            br#"{"model":"auto","messages":[{"role":"user","content":"which model answers?"}]}"#;
        let (status, answer) = send(
            address,
            &head("POST", CHAT_PATH, Some(&issued.token), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "the routed provider's answer: {answer}");
        assert_eq!(answer["id"], "routed-1");

        let request = seen.lock().unwrap().clone();
        assert!(
            request.contains(r#""model":"llama""#),
            "the routed model was not asked for: {request}"
        );
        assert!(
            request.contains("the-routed-key"),
            "the routed provider's own key was not used: {request}"
        );
        assert!(
            !request.contains(&issued.token),
            "the client's key reached the provider: {request}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_pass_through_quarantines_a_refused_key_and_tries_the_next_one() {
        // Two pool keys, and a provider that refuses the first with 401 and answers the second. The
        // client must see the second answer, and the first key must be quarantined for later calls.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let refused = r#"{"error":{"message":"bad key"}}"#;
        let answered = r#"{"id":"second-key","choices":[{"index":0,"message":{"role":"assistant","content":"from the second key"}}]}"#;
        let first = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: \
             {}\r\nConnection: close\r\n\r\n{refused}",
            refused.len()
        );
        let second = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: \
             {}\r\nConnection: close\r\n\r\n{answered}",
            answered.len()
        );
        spawn_scripted_provider(provider, vec![first, second], Arc::clone(&seen));

        let dir = tempfile::tempdir().unwrap();
        let (store, provider_id, token) =
            two_key_credentials(dir.path(), provider_address, 41).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hub = std::sync::Arc::new(Hub::new(
            store.pool().clone(),
            None,
            0,
            Some(dir.path().to_path_buf()),
        ));
        tokio::spawn(serve_listener(
            listener,
            hub,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        let body =
            br#"{"model":"auto","messages":[{"role":"user","content":"which model answers?"}]}"#;
        let (status, answer) = send(
            address,
            &head("POST", CHAT_PATH, Some(&token), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200, "the second key's answer: {answer}");
        assert_eq!(answer["id"], "second-key");

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "the first key was tried and refused");
        assert!(
            requests[0].contains("first-pool-key"),
            "the first attempt used the first key"
        );
        assert!(
            requests[1].contains("second-pool-key"),
            "the retry used the second key"
        );
        let keys = aerie_store::provider_keys::list(store.pool(), &provider_id)
            .await
            .unwrap();
        let first = keys.iter().find(|key| key.label == "one").unwrap();
        assert!(
            first
                .quarantined_until
                .is_some_and(|until| until > aerie_core::now_unix()),
            "the refused key is quarantined"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_streamed_pass_through_quarantines_a_refused_key_and_tries_the_next_one() {
        // A streamed request whose first key is refused must retry another key **before** anything
        // reaches the client. The first reply is a 401 on a JSON body, the second a valid event
        // stream; the client must see only the second.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let refused = r#"{"error":{"message":"bad key"}}"#;
        let first = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{refused}",
            refused.len()
        );
        let second = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                      Transfer-Encoding: chunked\r\n\r\n19\r\ndata: second-key-answer\n\n\r\n0\r\n\r\n"
            .to_owned();
        spawn_scripted_provider(provider, vec![first, second], Arc::clone(&seen));

        let dir = tempfile::tempdir().unwrap();
        let (store, provider_id, token) =
            two_key_credentials(dir.path(), provider_address, 43).await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let hub = std::sync::Arc::new(Hub::new(
            store.pool().clone(),
            None,
            0,
            Some(dir.path().to_path_buf()),
        ));
        tokio::spawn(serve_listener(
            listener,
            hub,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        let body = br#"{"model":"auto","messages":[{"role":"user","content":"hi"}],"stream":true}"#;
        let mut client = TcpStream::connect(address).await.unwrap();
        let mut request = head("POST", CHAT_PATH, Some(&token), body.len()).into_bytes();
        request.extend_from_slice(body);
        client.write_all(&request).await.unwrap();
        let answer = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let mut seen = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let read = client.read(&mut buffer).await.unwrap();
                assert!(read > 0, "the stream closed before an event arrived");
                seen.extend_from_slice(&buffer[..read]);
                if seen
                    .windows(b"second-key-answer".len())
                    .any(|window| window == b"second-key-answer")
                {
                    break seen;
                }
            }
        })
        .await
        .expect("the streamed answer arrived");
        let text = String::from_utf8_lossy(&answer);
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "the first key was tried and refused");
        assert!(
            requests[1].contains("second-pool-key"),
            "the retry used the second key: {}",
            requests[1]
        );
        let keys = aerie_store::provider_keys::list(store.pool(), &provider_id)
            .await
            .unwrap();
        let first = keys.iter().find(|key| key.label == "one").unwrap();
        assert!(
            first
                .quarantined_until
                .is_some_and(|until| until > aerie_core::now_unix()),
            "the refused key is quarantined"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_streamed_pass_through_reaches_the_client_as_it_arrives() {
        // A provider that sends its first event, waits, then sends the last one. The
        // wait is the proof: a buffered hub cannot show the first event before it is
        // over.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let recorded = Arc::clone(&seen);
        tokio::spawn(async move {
            let (mut stream, _) = provider.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer).into_owned();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(b"d\r\ndata: first\n\n\r\n").await.unwrap();
            stream.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            stream
                .write_all(b"c\r\ndata: last\n\n\r\n0\r\n\r\n")
                .await
                .unwrap();
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the planner reply".to_owned(),
            pool: None,
            endpoint: None,
            limit: None,
            forward: Some((
                format!("http://{provider_address}"),
                "the-hub-provider-key".to_owned(),
            )),
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        let mut client = TcpStream::connect(address).await.unwrap();
        let mut request = head("POST", CHAT_PATH, Some(GOOD_TOKEN), STREAM_BODY.len()).into_bytes();
        request.extend_from_slice(STREAM_BODY);
        client.write_all(&request).await.unwrap();

        let early = tokio::time::timeout(std::time::Duration::from_millis(250), async {
            let mut seen = Vec::new();
            let mut buffer = [0u8; 512];
            loop {
                let read = client.read(&mut buffer).await.unwrap();
                assert!(read > 0, "the connection closed before the first event");
                seen.extend_from_slice(&buffer[..read]);
                if let Some(end) = head_end(&seen) {
                    let head = std::str::from_utf8(&seen[..end]).unwrap();
                    assert!(
                        head.contains("Transfer-Encoding: chunked"),
                        "a streamed reply is framed as chunks: {head}"
                    );
                    if seen[end..].windows(11).any(|w| w == b"data: first") {
                        return seen[end..].to_vec();
                    }
                }
            }
        })
        .await
        .expect("the first event must arrive before the provider has finished");
        assert!(
            !early.windows(10).any(|w| w == b"data: last"),
            "the last event has not been made yet"
        );

        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        let body = format!(
            "{}{}",
            String::from_utf8_lossy(&early),
            String::from_utf8_lossy(&rest)
        );
        // The client sees chunked framing, which is the hub's own. Removing it must
        // leave exactly the two events the provider sent: no size from either side.
        let request = seen.lock().unwrap().clone();
        assert!(
            request.contains(r#""stream":true"#),
            "the client's body goes unchanged: {request}"
        );
        assert!(
            !request.contains(GOOD_TOKEN),
            "the client's key must not reach the provider: {request}"
        );
        let payload = deframe(body.as_bytes());
        assert_eq!(
            String::from_utf8_lossy(&payload),
            "data: first\n\ndata: last\n\n",
            "the framing in the reply belongs to the hub"
        );
    }

    /// Removes HTTP chunked framing from one streamed body.
    fn deframe(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = body;
        while let Some(end) = rest.windows(2).position(|window| window == b"\r\n") {
            let size = std::str::from_utf8(&rest[..end])
                .ok()
                .and_then(|line| usize::from_str_radix(line.trim(), 16).ok());
            let Some(size) = size else {
                break;
            };
            rest = &rest[end + 2..];
            if size == 0 || rest.len() < size {
                break;
            }
            out.extend_from_slice(&rest[..size]);
            rest = rest.get(size + 2..).unwrap_or_default();
        }
        out
    }

    /// Builds a listener whose key is bound to one project.
    async fn project_listener(
        store: &Store,
        project: &str,
        usage: aerie_llm::TokenUsage,
    ) -> (SocketAddr, Arc<Fake>) {
        let owner = aerie_store::current_owner(store.pool()).await.unwrap();
        let key = aerie_store::api_keys::issue(store.pool(), &owner.user_id.to_string(), "label")
            .await
            .unwrap();
        aerie_store::projects::create(store.pool(), project)
            .await
            .unwrap();
        aerie_store::projects::bind_key(store.pool(), &key.id, Some(project))
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage,
            project: Some(project.to_owned()),
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(owner_options()),
        ));
        (address, state)
    }

    #[tokio::test]
    async fn a_pass_through_request_is_attributed_and_recorded() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::projects::create(store.pool(), "acme")
            .await
            .unwrap();
        // A provider that answers with a plain completion and its own token count.
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_address = provider.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = provider.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = head_end(&buffer) {
                    let length = content_length(&buffer[..end]).unwrap_or(0);
                    if buffer.len() >= end + length {
                        break;
                    }
                }
            }
            let body = r#"{"id":"p-1","usage":{"prompt_tokens":7,"completion_tokens":5},"choices":[{"index":0,"message":{"role":"assistant","content":"from the provider"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: Some((
                format!("http://{provider_address}"),
                "the-hub-provider-key".to_owned(),
            )),
            usage: aerie_llm::TokenUsage::default(),
            project: Some("acme".to_owned()),
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options {
                pass_through: true,
                ..Options::default()
            }),
        ));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["id"], "p-1");

        let rows = audit_rows(store.pool()).await;
        let (_, detail) = rows
            .iter()
            .find(|row| row.0 == "api.request")
            .expect("a pass-through request is recorded");
        let detail: Value = serde_json::from_str(detail).unwrap();
        assert_eq!(detail["project"], "acme");
        assert_eq!(detail["status"], 200);
        assert_eq!(detail["bytes_in"], AUDIT_BODY.len());
        for (action, detail) in &rows {
            assert!(!detail.contains(GOOD_TOKEN), "{action}: {detail}");
            assert!(!detail.contains(PROMPT), "{action}: {detail}");
        }
        // The provider's own count is what the project is charged.
        let project = aerie_store::projects::get(store.pool(), "acme")
            .await
            .unwrap();
        let spend = aerie_store::projects::spend_on(
            store.pool(),
            &project.id,
            &crate::cli::utc_day(aerie_core::now_unix()),
        )
        .await
        .unwrap();
        assert_eq!(spend.calls, 1);
        assert_eq!(spend.tokens, 12);
        store.close().await;
    }

    #[tokio::test]
    async fn a_stated_category_that_does_not_fit_waits_for_the_cards_answer() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let (address, state) =
            project_listener(&store, "Work", aerie_llm::TokenUsage::default()).await;
        aerie_store::projects::set_categories(
            store.pool(),
            "Work",
            &["change".to_owned(), "review".to_owned()],
        )
        .await
        .unwrap();
        aerie_store::projects::create(store.pool(), "Personal")
            .await
            .unwrap();
        aerie_store::projects::set_categories(store.pool(), "Personal", &["support".to_owned()])
            .await
            .unwrap();

        let request = |category: &str| {
            window_chat_head(
                address,
                GOOD_TOKEN,
                &format!("x-aerie-category: {category}\r\n"),
                AUDIT_BODY.len(),
            )
        };
        // The request waits while nobody has answered, and the card's list names the question.
        let chat_head = request("support");
        let waiting = tokio::spawn(async move { send(address, &chat_head, AUDIT_BODY).await });
        let started = std::time::Instant::now();
        let question = loop {
            let pending = aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap();
            if let Some(question) = pending.into_iter().next() {
                break question;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "no question was raised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert_eq!(question.project, "Work");
        assert_eq!(question.alternatives, vec!["Personal".to_owned()]);
        assert!(question.reason.contains("declares change, review"));
        assert!(
            state.prompts.lock().unwrap().is_empty(),
            "a misfit never reaches the model while it waits"
        );

        // The card reads the question and answers `allow`; the parked request then continues and the
        // answer is remembered for the next one.
        let (status, listed) = send(
            address,
            &owner_head(address, "GET", PROJECT_FIT_PATH, 0),
            b"",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(listed["pending"][0]["id"], question.id);
        let answer =
            serde_json::to_vec(&serde_json::json!({"id": question.id, "action": "allow"})).unwrap();
        let answer_head = owner_head(address, "POST", PROJECT_FIT_PATH, answer.len());
        let (status, body) = send(address, &answer_head, &answer).await;
        assert_eq!(status, 200, "{body}");
        let (status, _) = waiting.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(state.prompts.lock().unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_mapped_account_passes_and_an_unmapped_one_parks_with_the_account_signal() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let (address, state) =
            project_listener(&store, "Work", aerie_llm::TokenUsage::default()).await;
        aerie_store::projects::create(store.pool(), "Personal")
            .await
            .unwrap();
        aerie_store::accounts::add(
            store.pool(),
            "Work",
            aerie_store::accounts::Kind::Mail,
            "work@example.test",
            "Work mail",
            "",
            Some("owner"),
        )
        .await
        .unwrap();
        aerie_store::accounts::add(
            store.pool(),
            "Personal",
            aerie_store::accounts::Kind::Mail,
            "me@example.test",
            "Personal mail",
            "",
            Some("owner"),
        )
        .await
        .unwrap();

        let request = |account: &str| {
            window_chat_head(
                address,
                GOOD_TOKEN,
                &format!("x-aerie-account: {account}\r\n"),
                AUDIT_BODY.len(),
            )
        };

        // A mapped account passes without a question and reaches the model.
        let (status, _) = send(address, &request("work@example.test"), AUDIT_BODY).await;
        assert_eq!(status, 200);
        assert!(
            aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(state.prompts.lock().unwrap().len(), 1);

        // An unmapped account parks the request with the account signal and names the account.
        let chat_head = request("me@example.test");
        let waiting = tokio::spawn(async move { send(address, &chat_head, AUDIT_BODY).await });
        let started = std::time::Instant::now();
        let question = loop {
            let pending = aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap();
            if let Some(question) = pending.into_iter().next() {
                break question;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "no account question was raised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert_eq!(question.project, "Work");
        assert_eq!(question.signal, aerie_store::project_fit::Signal::Account);
        assert_eq!(question.account.as_deref(), Some("me@example.test"));
        assert_eq!(question.account_kind.as_deref(), Some("mail"));
        assert!(
            question.reason.contains("me@example.test"),
            "the question names the account: {}",
            question.reason
        );
        assert_eq!(question.alternatives, vec!["Personal".to_owned()]);
        assert_eq!(
            state.prompts.lock().unwrap().len(),
            1,
            "a parked request never reaches the model"
        );

        // The card can read the signal, and `continue` lets this request run once.
        let (status, listed) = send(
            address,
            &owner_head(address, "GET", PROJECT_FIT_PATH, 0),
            b"",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(listed["pending"][0]["signal"], "account");
        let answer =
            serde_json::to_vec(&serde_json::json!({"id": question.id, "action": "continue"}))
                .unwrap();
        let answer_head = owner_head(address, "POST", PROJECT_FIT_PATH, answer.len());
        let (status, body) = send(address, &answer_head, &answer).await;
        assert_eq!(status, 200, "{body}");
        let (status, _) = waiting.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(state.prompts.lock().unwrap().len(), 2);

        // The decision is recorded with the account signal and the answer.
        let decisions = aerie_store::project_fit::decisions(store.pool(), Some("Work"))
            .await
            .unwrap();
        let decided = decisions
            .iter()
            .find(|row| row.id == question.id)
            .expect("the answered question is recorded");
        assert_eq!(decided.signal, aerie_store::project_fit::Signal::Account);
        assert_eq!(decided.account.as_deref(), Some("me@example.test"));
        assert_eq!(decided.action, "continue");
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_scope_can_block_a_mapped_account_and_the_task_header_narrows_too() {
        use aerie_store::accounts::{Kind, Scope};
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let (address, state) =
            project_listener(&store, "Work", aerie_llm::TokenUsage::default()).await;
        for account in ["work@example.test", "other@example.test"] {
            aerie_store::accounts::add(
                store.pool(),
                "Work",
                Kind::Mail,
                account,
                "",
                "",
                Some("owner"),
            )
            .await
            .unwrap();
        }
        aerie_store::bots::add(store.pool(), "Builder", "", "builder instructions")
            .await
            .unwrap();
        aerie_store::accounts::set_bot_accounts(
            store.pool(),
            "Builder",
            &[(Kind::Mail, "work@example.test")],
        )
        .await
        .unwrap();
        aerie_store::accounts::set_task_accounts(
            store.pool(),
            "task-1",
            &[(Kind::Mail, "work@example.test")],
        )
        .await
        .unwrap();
        let request = |account: &str, extra: &str| {
            window_chat_head(
                address,
                GOOD_TOKEN,
                &format!("x-aerie-account: {account}\r\n{extra}"),
                AUDIT_BODY.len(),
            )
        };
        let bot_head = request("other@example.test", "x-aerie-bot: Builder\r\n");
        let waiting = tokio::spawn(async move { send(address, &bot_head, AUDIT_BODY).await });
        let started = std::time::Instant::now();
        let question = loop {
            let pending = aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap();
            if let Some(question) = pending.into_iter().next() {
                break question;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "no bot-scope account question was raised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert_eq!(question.bot.as_deref(), Some("Builder"));
        assert!(
            question.reason.contains("Builder"),
            "the reason names the scope: {}",
            question.reason
        );
        let answer =
            serde_json::to_vec(&serde_json::json!({"id": question.id, "action": "continue"}))
                .unwrap();
        let answer_head = owner_head(address, "POST", PROJECT_FIT_PATH, answer.len());
        let (status, _) = send(address, &answer_head, &answer).await;
        assert_eq!(status, 200);
        let (status, _) = waiting.await.unwrap();
        assert_eq!(status, 200);
        // The task scope blocks the same mapped account when no bot narrows it.
        let task_head = request("other@example.test", "x-aerie-task: task-1\r\n");
        let waiting = tokio::spawn(async move { send(address, &task_head, AUDIT_BODY).await });
        let started = std::time::Instant::now();
        let question = loop {
            let pending = aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap();
            if let Some(question) = pending.into_iter().next() {
                break question;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "no task-scope account question was raised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert_eq!(question.task.as_deref(), Some("task-1"));
        let answer =
            serde_json::to_vec(&serde_json::json!({"id": question.id, "action": "continue"}))
                .unwrap();
        let answer_head = owner_head(address, "POST", PROJECT_FIT_PATH, answer.len());
        let (status, _) = send(address, &answer_head, &answer).await;
        assert_eq!(status, 200);
        let (status, _) = waiting.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(state.prompts.lock().unwrap().len(), 2);
        let scope = Scope {
            bot: Some("Builder"),
            task: Some("task-1"),
        };
        assert_eq!(
            aerie_store::accounts::permits(
                store.pool(),
                "Work",
                Kind::Mail,
                "other@example.test",
                scope
            )
            .await
            .unwrap(),
            aerie_store::accounts::Permit::OutsideBot
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_absent_account_header_changes_nothing() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let (address, state) =
            project_listener(&store, "Work", aerie_llm::TokenUsage::default()).await;

        let (status, _) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(state.prompts.lock().unwrap().len(), 1);
        assert!(
            aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap()
                .is_empty(),
            "an absent account header raises no question"
        );
        assert!(
            aerie_store::project_fit::decisions(store.pool(), Some("Work"))
                .await
                .unwrap()
                .is_empty(),
            "an absent account header records no decision"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_project_over_its_cap_parks_a_budget_question_and_names_the_ones_with_room() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let (address, state) =
            project_listener(&store, "acme", aerie_llm::TokenUsage::default()).await;
        aerie_store::projects::set_scope(store.pool(), "acme", None, Some(1), None)
            .await
            .unwrap();
        // One project has no cap and has room; another has spent its cap and does not.
        aerie_store::projects::create(store.pool(), "spare")
            .await
            .unwrap();
        let full = aerie_store::projects::create(store.pool(), "full")
            .await
            .unwrap();
        aerie_store::projects::set_scope(store.pool(), "full", None, Some(1), None)
            .await
            .unwrap();
        let project = aerie_store::projects::get(store.pool(), "acme")
            .await
            .unwrap();
        let day = crate::cli::utc_day(aerie_core::now_unix());
        aerie_store::projects::record_spend(store.pool(), &full.id, &day, 1, 0)
            .await
            .unwrap();

        // The first call is allowed and counted.
        let (status, _) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 200);
        // The cap is reached, so the next call parks the same question a category misfit raises.
        let chat_head = head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len());
        let waiting = tokio::spawn(async move { send(address, &chat_head, AUDIT_BODY).await });
        let started = std::time::Instant::now();
        let question = loop {
            let pending = aerie_store::project_fit::pending(store.pool(), aerie_core::now_unix())
                .await
                .unwrap();
            if let Some(question) = pending.into_iter().next() {
                break question;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "no budget question was raised"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert_eq!(question.project, "acme");
        assert_eq!(question.signal, aerie_store::project_fit::Signal::Budget);
        assert_eq!(question.alternatives, vec!["spare".to_owned()]);
        assert!(
            question.reason.contains("made its 1 calls"),
            "{}",
            question.reason
        );
        assert!(
            question.reason.contains("projects with room: spare"),
            "{}",
            question.reason
        );
        assert!(
            state.prompts.lock().unwrap().len() == 1,
            "the parked request never reached the model"
        );

        // The card names the budget signal and the project that has room.
        let (status, listed) = send(
            address,
            &owner_head(address, "GET", PROJECT_FIT_PATH, 0),
            b"",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(listed["pending"][0]["signal"], "budget");
        assert_eq!(listed["pending"][0]["alternatives"][0], "spare");

        // `continue` lets this one call through, and it is charged as the call that crossed the cap.
        let answer =
            serde_json::to_vec(&serde_json::json!({"id": question.id, "action": "continue"}))
                .unwrap();
        let answer_head = owner_head(address, "POST", PROJECT_FIT_PATH, answer.len());
        let (status, body) = send(address, &answer_head, &answer).await;
        assert_eq!(status, 200, "{body}");
        let (status, _) = waiting.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(state.prompts.lock().unwrap().len(), 2);
        assert_eq!(
            aerie_store::projects::spend_on(store.pool(), &project.id, &day)
                .await
                .unwrap()
                .calls,
            2,
            "the call a person allowed is charged"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_approval_request_reports_pending_and_then_approved() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        let argv = vec!["rm".to_owned(), "-rf".to_owned(), "/opt/x".to_owned()];
        let id = aerie_store::api_approvals::create(store.pool(), "m-1", &argv)
            .await
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options::default()),
        ));

        let path = format!("{APPROVAL_PATH_PREFIX}{id}");
        let (status, body) = send(address, &get_head(&path, Some(GOOD_TOKEN), None), &[]).await;
        assert_eq!(status, 200);
        let value = body;
        assert_eq!(value["state"], "pending");
        assert_eq!(value["argv"][0], "rm");
        assert_eq!(value["machine"], "m-1");

        // The owner approves the exact command, so the request reports approved.
        let master = aerie_store::secret_store::MasterKey::from_bytes([4u8; 32]);
        let owner = aerie_store::current_owner(store.pool()).await.unwrap();
        aerie_store::approvals::issue(
            store.pool(),
            &master,
            "m-1",
            &aerie_policy::grant::action_hash(&argv),
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        let (status, body) = send(address, &get_head(&path, Some(GOOD_TOKEN), None), &[]).await;
        assert_eq!(status, 200);
        let value = body;
        assert_eq!(value["state"], "approved");

        // An unknown identifier is not a hint that a request exists.
        let (status, _) = send(
            address,
            &get_head(
                &format!("{APPROVAL_PATH_PREFIX}nope"),
                Some(GOOD_TOKEN),
                None,
            ),
            &[],
        )
        .await;
        assert_eq!(status, 404);
        // And the route needs a key.
        let (status, _) = send(address, &get_head(&path, None, None), &[]).await;
        assert_eq!(status, 401);
        store.close().await;
    }

    #[tokio::test]
    async fn an_embedding_request_writes_one_api_row_without_the_text() {
        let store = Store::open_memory().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(Options::default()),
        ));

        let body = br#"{"model":"ignored","input":["alpha","beta"]}"#;
        let (status, _) = send(
            address,
            &head("POST", EMBEDDINGS_PATH, Some(GOOD_TOKEN), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 200);

        let rows = audit_rows(store.pool()).await;
        assert_eq!(rows.len(), 1);
        let (action, detail) = &rows[0];
        assert_eq!(action, "api.request");
        assert!(!detail.contains("alpha"), "{detail}");
        let detail: Value = serde_json::from_str(detail).unwrap();
        assert_eq!(detail["route"], EMBEDDINGS_PATH);
        assert_eq!(detail["input_count"], 2);
        assert_eq!(detail["status"], 200);
        store.close().await;
    }

    #[tokio::test]
    async fn a_stream_request_answers_events() {
        let (address, _) = start().await;
        let (status, head, body) = stream_request(address, STREAM_BODY, None).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "content-type").as_deref(),
            Some("text/event-stream")
        );
        assert_eq!(
            response_header(&head, "cache-control").as_deref(),
            Some("no-cache")
        );
        assert_eq!(
            response_header(&head, "connection").as_deref(),
            Some("keep-alive")
        );
        assert_eq!(
            response_header(&head, "x-accel-buffering").as_deref(),
            Some("no")
        );

        let lines: Vec<&str> = body
            .lines()
            .filter(|line| line.starts_with("data: "))
            .collect();
        assert!(lines.len() >= 2);
        assert_eq!(lines.last().copied(), Some("data: [DONE]"));

        let mut content = String::new();
        for line in &lines[..lines.len() - 1] {
            let chunk = chunk_of(line);
            assert_eq!(chunk.object, CHUNK_OBJECT);
            assert_eq!(chunk.model, "test-model");
            assert_eq!(chunk.choices[0].index, 0);
            content.push_str(
                chunk.choices[0]
                    .delta
                    .content
                    .as_deref()
                    .unwrap_or_default(),
            );
        }
        assert_eq!(content, "the reply");

        let last = chunk_of(lines[lines.len() - 2]);
        assert_eq!(last.choices[0].delta.content, None);
        assert_eq!(last.choices[0].finish_reason.as_deref(), Some("stop"));
    }

    #[tokio::test]
    async fn a_stream_never_splits_a_character() {
        let reply = "é".repeat(500);
        let (address, _) = start_with_reply(Options::default(), &reply).await;
        let (status, _, body) = stream_request(address, STREAM_BODY, None).await;
        assert_eq!(status, 200);

        let mut pieces = Vec::new();
        for line in body.lines().filter(|line| line.starts_with("data: ")) {
            if line == "data: [DONE]" {
                continue;
            }
            let chunk = chunk_of(line);
            if let Some(content) = &chunk.choices[0].delta.content {
                assert!(content.chars().count() <= STREAM_CHUNK_CHARS);
                assert!(content.chars().all(|character| character == 'é'));
                pieces.push(content.clone());
            }
        }
        assert_eq!(pieces.concat(), reply);
        assert_eq!(pieces.len(), 3);
    }

    #[tokio::test]
    async fn the_stream_reply_carries_an_allowed_origin() {
        let (address, _) = start_with(Options {
            ui_dir: None,
            allow_origins: vec!["http://127.0.0.1:5173".to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        let (status, head, _) =
            stream_request(address, STREAM_BODY, Some("http://127.0.0.1:5173")).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "access-control-allow-origin").as_deref(),
            Some("http://127.0.0.1:5173")
        );
    }

    #[tokio::test]
    async fn a_closed_socket_ends_the_stream_without_a_failure() {
        let (mut client, server) = tokio::io::duplex(64);
        let state = Arc::new(Fake::with_reply(&"é".repeat(500)));
        let task = tokio::spawn(exchange(
            server,
            state,
            Arc::new(Options::default()),
            peer(),
            peer(),
        ));
        let mut request = chat_head(None, STREAM_BODY.len()).into_bytes();
        request.extend_from_slice(STREAM_BODY);
        client.write_all(&request).await.unwrap();
        let mut buffer = [0u8; 32];
        assert!(client.read(&mut buffer).await.unwrap() > 0);
        drop(client);
        assert!(task.await.is_ok());
    }

    #[tokio::test]
    async fn a_good_request_reaches_the_asker() {
        let (address, fake) = start().await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["object"], "chat.completion");
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["choices"][0]["message"]["content"], "the reply");
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            fake.prompts.lock().unwrap().as_slice(),
            &[("user-1".to_owned(), "hi".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_request_with_tools_answers_with_one_call() {
        let (address, _fake) = start_with_reply(Options::default(), PROPOSAL).await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), TOOLS_BODY.len()),
            TOOLS_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
        let calls = body["choices"][0]["message"]["tool_calls"]
            .as_array()
            .unwrap();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0]["id"].as_str().unwrap().is_empty());
        assert_eq!(calls[0]["type"], "function");
        assert_eq!(calls[0]["function"]["name"], "aerie_run");
        let arguments: serde_json::Value =
            serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            arguments,
            json!({"argv":["uname","-a"],"machine":"m-1","reason":"kernel"})
        );
    }

    #[tokio::test]
    async fn a_refused_proposal_answers_with_content_and_no_call() {
        let (address, _fake) = start_with_reply(Options::default(), REFUSED_PROPOSAL).await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), TOOLS_BODY.len()),
            TOOLS_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        let content = body["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(content.contains("refuses"), "{content}");
        assert!(body["choices"][0]["message"].get("tool_calls").is_none());
    }

    #[tokio::test]
    async fn a_proposal_that_needs_an_approval_names_the_request() {
        // The reply proposes an R2 delete on a named machine, so the answer is a
        // place to watch rather than a refusal: the client polls, the owner
        // approves, and the client calls again.
        const R2_PROPOSAL: &str =
            r#"{"argv":["rm","-rf","/opt/data/build"],"machine":"m-1","reason":"clean"}"#;
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: R2_PROPOSAL.to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            state,
            None,
            Arc::new(Options::default()),
        ));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), TOOLS_BODY.len()),
            TOOLS_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        let content = body["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(content.contains("GET /v1/approvals/"), "{content}");

        // The request exists, and it holds the exact command.
        let id = content
            .split("GET /v1/approvals/")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap();
        let request = aerie_store::api_approvals::get(store.pool(), id)
            .await
            .unwrap()
            .expect("the request is recorded");
        assert_eq!(request.argv[0], "rm");
        assert_eq!(request.machine_id, "m-1");
        store.close().await;
    }

    #[tokio::test]
    async fn a_request_with_tools_answers_plain_content() {
        let (address, _fake) = start_with_reply(Options::default(), "the reply").await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), TOOLS_BODY.len()),
            TOOLS_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["message"]["content"], "the reply");
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        assert!(body["choices"][0]["message"].get("tool_calls").is_none());
    }

    #[tokio::test]
    async fn a_request_without_tools_keeps_the_proposal_as_content() {
        let (address, _fake) = start_with_reply(Options::default(), PROPOSAL).await;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), BODY.len()),
            BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["message"]["content"], PROPOSAL);
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        assert!(body["choices"][0]["message"].get("tool_calls").is_none());
    }

    #[tokio::test]
    async fn a_good_request_writes_one_api_row_and_one_provider_row() {
        let store = Store::open_memory().await.unwrap();
        crate::provider::set_audit_pool(store.pool().clone());
        let base_url = start_provider("the reply").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: Some(FakeEndpoint {
                broker: crate::broker::Broker::new(),
                base_url,
            }),
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(Options::default()),
        ));

        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some(GOOD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["choices"][0]["message"]["content"], "the reply");

        let rows = audit_rows(store.pool()).await;
        let requests = rows.iter().filter(|row| row.0 == "api.request").count();
        let calls = rows.iter().filter(|row| row.0 == "provider.call").count();
        assert_eq!(requests, 1);
        assert_eq!(calls, 1);
        for (action, detail) in &rows {
            assert!(!detail.contains(GOOD_TOKEN), "{action}: {detail}");
            assert!(!detail.contains(PROMPT), "{action}: {detail}");
        }
        let (_, detail) = rows.iter().find(|row| row.0 == "api.request").unwrap();
        let detail: Value = serde_json::from_str(detail).unwrap();
        assert_eq!(detail["route"], CHAT_PATH);
        assert_eq!(detail["api_key_id"], token_hint(GOOD_TOKEN));
        assert_eq!(detail["status"], 200);
        assert_eq!(detail["bytes_in"], AUDIT_BODY.len());
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_request_writes_one_refused_row_and_no_request_row() {
        let store = Store::open_memory().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(Options::default()),
        ));

        let (status, _) = send(
            address,
            &head("POST", CHAT_PATH, Some(BAD_TOKEN), AUDIT_BODY.len()),
            AUDIT_BODY,
        )
        .await;
        assert_eq!(status, 401);

        let rows = audit_rows(store.pool()).await;
        let refused = rows.iter().filter(|row| row.0 == "api.refused").count();
        let requests = rows.iter().filter(|row| row.0 == "api.request").count();
        assert_eq!(refused, 1);
        assert_eq!(requests, 0);
        for (action, detail) in &rows {
            assert!(!detail.contains(BAD_TOKEN), "{action}: {detail}");
            assert!(!detail.contains(PROMPT), "{action}: {detail}");
            assert!(detail.contains("127.0.0.1"), "{action}: {detail}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn the_health_check_writes_no_audit_row() {
        let store = Store::open_memory().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: "the reply".to_owned(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(Options::default()),
        ));

        let (status, _) = send(address, &head("GET", HEALTH_PATH, None, 0), b"").await;
        assert_eq!(status, 200);
        assert!(audit_rows(store.pool()).await.is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn the_health_check_needs_no_key() {
        let (address, _) = start().await;
        let (status, body) = send(address, &head("GET", HEALTH_PATH, None, 0), b"").await;
        assert_eq!(status, 200);
        assert_eq!(body, json!({"status": "ok"}));
    }

    #[test]
    fn a_remote_plaintext_bind_is_refused() {
        let address: SocketAddr = "0.0.0.0:8790".parse().unwrap();
        assert!(require_tls_for_remote(address, false).is_err());
        assert!(require_tls_for_remote(address, true).is_ok());
        let loopback: SocketAddr = "127.0.0.1:8790".parse().unwrap();
        assert!(require_tls_for_remote(loopback, false).is_ok());
    }

    #[tokio::test]
    async fn a_traversing_path_is_forbidden() {
        let (address, _dir) = start_ui().await;
        let (status, _, _) = raw(address, &get("/../secret.txt")).await;
        assert_eq!(status, 403);
        let (status, _, _) = raw(address, &get("/assets/../../secret.txt")).await;
        assert_eq!(status, 403);
    }

    #[tokio::test]
    async fn a_missing_asset_is_not_found() {
        let (address, _dir) = start_ui().await;
        let (status, _, _) = raw(address, &get("/assets/missing.js")).await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn the_root_serves_the_shell_and_a_route_falls_back() {
        let (address, _dir) = start_ui().await;
        let (status, head, body) = raw(address, &get("/")).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "content-type").as_deref(),
            Some("text/html; charset=utf-8")
        );
        assert!(std::str::from_utf8(&body).unwrap().contains("aerie shell"));

        let (status, _, body) = raw(address, &get("/chat/1")).await;
        assert_eq!(status, 200);
        assert!(std::str::from_utf8(&body).unwrap().contains("aerie shell"));

        let (status, head, _) = raw(address, &get("/assets/app.js")).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "content-type").as_deref(),
            Some("text/javascript; charset=utf-8")
        );
    }

    #[tokio::test]
    async fn an_allowed_origin_gets_the_header() {
        let (address, _) = start_with(Options {
            ui_dir: None,
            allow_origins: vec!["http://127.0.0.1:5173".to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        let request = "OPTIONS /v1/chat/completions HTTP/1.1\r\nHost: test\r\nOrigin: http://127.0.0.1:5173\r\n\r\n";
        let (status, head, _) = raw(address, request).await;
        assert_eq!(status, 204);
        assert_eq!(
            response_header(&head, "access-control-allow-origin").as_deref(),
            Some("http://127.0.0.1:5173")
        );
        assert_eq!(
            response_header(&head, "access-control-allow-headers").as_deref(),
            Some(CORS_ALLOW_HEADERS)
        );
        assert_eq!(
            response_header(&head, "access-control-allow-methods").as_deref(),
            Some(CORS_ALLOW_METHODS)
        );
        assert_eq!(
            response_header(&head, "access-control-max-age").as_deref(),
            Some(CORS_MAX_AGE)
        );
    }

    #[tokio::test]
    async fn an_unlisted_origin_gets_no_header() {
        let (address, _) = start_with(Options {
            ui_dir: None,
            allow_origins: vec!["http://127.0.0.1:5173".to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        let request = "OPTIONS /v1/chat/completions HTTP/1.1\r\nHost: test\r\nOrigin: http://evil.example\r\n\r\n";
        let (status, head, _) = raw(address, request).await;
        assert_eq!(status, 204);
        assert_eq!(response_header(&head, "access-control-allow-origin"), None);

        let request = "POST /v1/chat/completions HTTP/1.1\r\nHost: test\r\nOrigin: http://evil.example\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: 69\r\n\r\n{\"model\":\"ignored\",\"messages\":[{\"role\":\"user\",\"content\":\"hi\"}]}";
        let (status, head, _) = raw(address, request).await;
        assert_eq!(status, 200);
        assert_eq!(response_header(&head, "access-control-allow-origin"), None);
    }

    #[tokio::test]
    async fn the_post_reply_carries_an_allowed_origin() {
        let (address, _) = start_with(Options {
            ui_dir: None,
            allow_origins: vec!["http://127.0.0.1:5173".to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        let request = "POST /v1/chat/completions HTTP/1.1\r\nHost: test\r\nOrigin: http://127.0.0.1:5173\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nContent-Length: 69\r\n\r\n{\"model\":\"ignored\",\"messages\":[{\"role\":\"user\",\"content\":\"hi\"}]}";
        let (status, head, _) = raw(address, request).await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "access-control-allow-origin").as_deref(),
            Some("http://127.0.0.1:5173")
        );
    }

    #[tokio::test]
    async fn options_is_no_content() {
        let (address, _) = start().await;
        let request = "OPTIONS /v1/chat/completions HTTP/1.1\r\nHost: test\r\n\r\n";
        let (status, _, body) = raw(address, request).await;
        assert_eq!(status, 204);
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn the_model_list_needs_a_key() {
        let (address, _) = start().await;
        let (status, _, body) = raw(address, &get_head(MODELS_PATH, None, None)).await;
        assert_eq!(status, 401);
        let error: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["error"]["code"], "invalidapikey");
    }

    #[tokio::test]
    async fn the_model_list_holds_one_entry() {
        let (address, _) = start().await;
        let (status, _, body) = raw(address, &get_head(MODELS_PATH, Some(GOOD_TOKEN), None)).await;
        assert_eq!(status, 200);
        let list: ModelList = serde_json::from_slice(&body).unwrap();
        assert_eq!(list.object, MODEL_LIST_OBJECT);
        assert_eq!(list.data.len(), 1);
        assert_eq!(list.data[0].id, MODEL_NAME);
        assert_eq!(list.data[0].object, MODEL_OBJECT);
        assert_eq!(list.data[0].owned_by, MODEL_OWNER);
    }

    #[tokio::test]
    async fn one_model_is_served() {
        let (address, _) = start().await;
        let path = format!("{MODELS_PATH}/{MODEL_NAME}");
        let (status, _, body) = raw(address, &get_head(&path, Some(GOOD_TOKEN), None)).await;
        assert_eq!(status, 200);
        let model: Model = serde_json::from_slice(&body).unwrap();
        assert_eq!(model.id, MODEL_NAME);
        assert_eq!(model.object, MODEL_OBJECT);
        assert_eq!(model.owned_by, MODEL_OWNER);
    }

    #[tokio::test]
    async fn an_unknown_model_is_not_found() {
        let (address, _) = start().await;
        let (status, _, body) = raw(
            address,
            &get_head("/v1/models/other", Some(GOOD_TOKEN), None),
        )
        .await;
        assert_eq!(status, 404);
        let error: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["error"]["message"], "no such model");
        assert_eq!(error["error"]["type"], "aerie_error");
        assert_eq!(error["error"]["code"], "modelnotfound");
    }

    #[tokio::test]
    async fn the_model_list_carries_an_allowed_origin() {
        let (address, _) = start_with(Options {
            ui_dir: None,
            allow_origins: vec!["http://127.0.0.1:5173".to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        })
        .await;
        let (status, head, _) = raw(
            address,
            &get_head(MODELS_PATH, Some(GOOD_TOKEN), Some("http://127.0.0.1:5173")),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            response_header(&head, "access-control-allow-origin").as_deref(),
            Some("http://127.0.0.1:5173")
        );
    }

    const DESKTOP_ORIGIN: &str = "http://127.0.0.1:5173";

    /// Starts a listener with a store, so a desktop ticket can be checked.
    async fn desktop_listener() -> (SocketAddr, Store) {
        let store = Store::open_memory().await.unwrap();
        let address = desktop_listener_with(&store).await;
        (address, store)
    }

    /// Starts a desktop listener over a store that the caller already has.
    ///
    /// The end-to-end check needs one store behind both the API listener and the
    /// agent transport, which is what a deployment with `serve --api-bind` is.
    async fn desktop_listener_with(store: &Store) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake {
            prompts: Mutex::new(Vec::new()),
            reply: String::new(),
            pool: Some(store.pool().clone()),
            endpoint: None,
            limit: None,
            forward: None,
            usage: aerie_llm::TokenUsage::default(),
            project: None,
            loopback: false,
            trace: None,
            cancels: None,
        });
        let options = Options {
            ui_dir: None,
            allow_origins: vec![DESKTOP_ORIGIN.to_owned()],
            requests_per_minute: 0,
            data_dir: None,
            pass_through: false,
            sessions: None,
            owner_secret: None,
        };
        tokio::spawn(serve_listener(
            listener,
            Arc::clone(&state),
            None,
            Arc::new(canonical_options(options).await.unwrap()),
        ));
        address
    }

    /// Opens one desktop session in the store.
    async fn desktop_session(store: &Store, machine: &str) -> aerie_store::desktop::Session {
        aerie_store::desktop::open(store.pool(), machine, "image", ":99", "owner", false)
            .await
            .unwrap()
    }

    /// Builds a desktop request. An absent origin or ticket leaves its header out.
    fn desktop_head(session: &str, origin: Option<&str>, ticket: Option<&str>) -> String {
        let origin = origin
            .map(|value| format!("Origin: {value}\r\n"))
            .unwrap_or_default();
        let ticket = ticket
            .map(|value| format!("X-Desktop-Ticket: {value}\r\n"))
            .unwrap_or_default();
        format!("GET {DESKTOP_PATH_PREFIX}{session} HTTP/1.1\r\nHost: test\r\n{origin}{ticket}\r\n")
    }

    #[tokio::test]
    async fn a_desktop_request_without_an_origin_is_refused() {
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let (status, _, _) = raw(
            address,
            &desktop_head(&session.id, None, Some(&ticket.token)),
        )
        .await;
        assert_eq!(status, 403, "a non-browser upgrade is not accepted");
        aerie_store::desktop::consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect("a refused request does not consume the ticket");
    }

    #[tokio::test]
    async fn a_desktop_request_from_a_foreign_origin_is_refused() {
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let (status, _, _) = raw(
            address,
            &desktop_head(
                &session.id,
                Some("http://evil.example"),
                Some(&ticket.token),
            ),
        )
        .await;
        assert_eq!(status, 403);
        aerie_store::desktop::consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect("a foreign origin does not consume the ticket");
    }

    #[tokio::test]
    async fn the_desktop_stream_route_bypasses_the_window_gate_only_with_a_ticket_and_origin() {
        // `/admin/desktop/<session>` is admitted before `handle()` because it takes the socket over
        // for a WebSocket. It must keep its own Origin allow-list and one-time ticket gate, and an
        // owner secret header must not stand in for either.
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let with_secret = format!(
            "GET {DESKTOP_PATH_PREFIX}{} HTTP/1.1\r\nHost: test\r\nOrigin: http://evil.example\r\n\
             {OWNER_SECRET_HEADER}: anything\r\nX-Desktop-Ticket: {}\r\n\r\n",
            session.id, ticket.token
        );
        let (status, _, _) = raw(address, &with_secret).await;
        assert_eq!(
            status, 403,
            "an owner secret does not replace the origin check"
        );
        let no_origin = format!(
            "GET {DESKTOP_PATH_PREFIX}{} HTTP/1.1\r\nHost: test\r\n\
             {OWNER_SECRET_HEADER}: anything\r\nX-Desktop-Ticket: {}\r\n\r\n",
            session.id, ticket.token
        );
        let (status, _, _) = raw(address, &no_origin).await;
        assert_eq!(status, 403, "a missing origin is still refused");
        let accepted = desktop_head(&session.id, Some(DESKTOP_ORIGIN), Some(&ticket.token));
        let (status, _, _) = raw(address, &accepted).await;
        assert_ne!(status, 403, "the ticket and origin still admit the stream");
    }

    #[tokio::test]
    async fn a_valid_desktop_ticket_is_consumed_once() {
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let request = desktop_head(&session.id, Some(DESKTOP_ORIGIN), Some(&ticket.token));
        let (first, _, _) = raw(address, &request).await;
        assert_ne!(first, 403, "the ticket is accepted on the first request");
        let (second, _, _) = raw(address, &request).await;
        assert_eq!(second, 403, "a used ticket is refused");
    }

    #[tokio::test]
    async fn a_desktop_ticket_for_another_session_is_refused() {
        let (address, store) = desktop_listener().await;
        let first = desktop_session(&store, "machine-1").await;
        let second = desktop_session(&store, "machine-2").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &first.id, "owner", 0)
            .await
            .unwrap();
        let (status, _, _) = raw(
            address,
            &desktop_head(&second.id, Some(DESKTOP_ORIGIN), Some(&ticket.token)),
        )
        .await;
        assert_eq!(status, 403);
        aerie_store::desktop::consume_ticket(store.pool(), &ticket.token, &first.id)
            .await
            .expect("a ticket keeps working for the session it names");
    }

    /// Builds a real upgrade request that offers subprotocols.
    fn desktop_upgrade_head(
        session: &str,
        origin: Option<&str>,
        protocols: &[&str],
        ticket: Option<&str>,
    ) -> String {
        let origin = origin
            .map(|value| format!("Origin: {value}\r\n"))
            .unwrap_or_default();
        let ticket = ticket
            .map(|value| format!("X-Desktop-Ticket: {value}\r\n"))
            .unwrap_or_default();
        let protocols = if protocols.is_empty() {
            String::new()
        } else {
            format!("Sec-WebSocket-Protocol: {}\r\n", protocols.join(", "))
        };
        format!(
            "GET {DESKTOP_PATH_PREFIX}{session} HTTP/1.1\r\nHost: test\r\n{origin}{ticket}{protocols}\
             Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        )
    }

    #[tokio::test]
    async fn a_desktop_ticket_in_the_subprotocol_is_accepted_and_echoed() {
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let entry = format!("{DESKTOP_SUBPROTOCOL_PREFIX}{}", ticket.token);
        let request = desktop_upgrade_head(&session.id, Some(DESKTOP_ORIGIN), &[&entry], None);
        let (status, head, _) = raw(address, &request).await;
        assert_eq!(status, 101, "the browser subprotocol carries the ticket");
        assert_eq!(
            response_header(&head, "sec-websocket-protocol").as_deref(),
            Some(DESKTOP_SUBPROTOCOL),
            "the reply selects the bare protocol name"
        );
        let (second, _, _) = raw(address, &request).await;
        assert_eq!(second, 403, "the subprotocol ticket is used once");
    }

    #[tokio::test]
    async fn two_desktop_subprotocol_tickets_are_refused() {
        let (address, store) = desktop_listener().await;
        let session = desktop_session(&store, "machine-1").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let first = format!("{DESKTOP_SUBPROTOCOL_PREFIX}{}", ticket.token);
        let second = format!("{DESKTOP_SUBPROTOCOL_PREFIX}another-ticket");
        let (status, _, _) = raw(
            address,
            &desktop_upgrade_head(&session.id, Some(DESKTOP_ORIGIN), &[&first, &second], None),
        )
        .await;
        assert_eq!(status, 403, "two ticket entries are ambiguous");
        aerie_store::desktop::consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect("an ambiguous request does not consume the ticket");
    }

    /// The machine that the end-to-end check enrols.
    const DESKTOP_MACHINE_IMAGE: &str = "registry.example/desktop:1";

    /// Starts a hub transport listener over the store and returns its address and
    /// the signal that drains it.
    async fn desktop_transport(
        store: &Store,
    ) -> (
        SocketAddr,
        tokio::sync::watch::Sender<crate::hub_lease::Drain>,
    ) {
        let context = std::sync::Arc::new(crate::transport::HubContext {
            store: store.clone(),
            registry: crate::session::SessionRegistry::new(),
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::env::temp_dir(),
            data_dir: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        let listener = crate::transport::bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (drain, signal) = tokio::sync::watch::channel(crate::hub_lease::Drain::Serve);
        tokio::spawn(crate::transport::serve_until(
            listener, context, None, signal,
        ));
        (address, drain)
    }

    /// One agent over the real protocol: an enrolment, then a machine session.
    async fn desktop_agent(
        address: SocketAddr,
        store: &Store,
        owner: &aerie_core::UserId,
    ) -> (
        String,
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        async fn dial(
            address: SocketAddr,
            credential: &str,
        ) -> tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        > {
            let mut request = format!("ws://{address}/agent")
                .into_client_request()
                .unwrap();
            request
                .headers_mut()
                .insert(crate::transport::AUTH_HEADER, credential.parse().unwrap());
            tokio_tungstenite::connect_async(request).await.unwrap().0
        }

        fn hello() -> aerie_protocol::Envelope {
            aerie_protocol::Envelope::new(aerie_protocol::Payload::Hello(
                aerie_protocol::messages::Hello {
                    agent_version: "0.0.0".to_owned(),
                    machine_id: None,
                    hostname: "desktop-host".to_owned(),
                    os: "linux".to_owned(),
                    arch: "x86_64".to_owned(),
                    capabilities: Vec::new(),
                },
            ))
        }

        fn text(envelope: &aerie_protocol::Envelope) -> tokio_tungstenite::tungstenite::Message {
            tokio_tungstenite::tungstenite::Message::Text(
                String::from_utf8(envelope.to_bytes().unwrap())
                    .unwrap()
                    .into(),
            )
        }

        let token = aerie_store::enrolment::issue_token(store.pool(), owner, 600)
            .await
            .unwrap();
        let mut enrol = dial(address, &format!("Aerie-Enrol {}:end-to-end", token.token)).await;
        enrol.send(text(&hello())).await.unwrap();
        let receipt = aerie_protocol::enrolment::EnrolmentReceipt::from_frame(
            &enrol.next().await.unwrap().unwrap().into_text().unwrap(),
        )
        .unwrap();
        let _welcome = enrol.next().await.unwrap().unwrap();
        let machine = receipt.machine_id.to_string();
        let mut socket = dial(address, &format!("Aerie {machine}:{}", receipt.secret)).await;
        socket.send(text(&hello())).await.unwrap();
        let _welcome = socket.next().await.unwrap().unwrap();
        (machine, socket)
    }

    /// Answers one desktop open and sends one frame, then waits for the close.
    ///
    /// This is the agent's side of the exchange, written with the protocol's own
    /// messages: the report names the image and the display, and the frame is the
    /// first pixel path a browser sees.
    async fn answer_desktop(
        mut socket: tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        frame: Vec<u8>,
    ) {
        use futures_util::{SinkExt, StreamExt};
        while let Some(message) = socket.next().await {
            let Ok(message) = message else { return };
            let Ok(text) = message.into_text() else {
                continue;
            };
            let Ok(envelope) = aerie_protocol::Envelope::from_bytes(text.as_bytes()) else {
                continue;
            };
            match envelope.message {
                aerie_protocol::Payload::DesktopOpen(open) => {
                    for payload in [
                        aerie_protocol::Payload::DesktopOpened(
                            aerie_protocol::messages::DesktopOpened {
                                session_id: open.session_id.clone(),
                                terminal_id: "surface-1".to_owned(),
                                container_image: DESKTOP_MACHINE_IMAGE.to_owned(),
                                display: ":101".to_owned(),
                            },
                        ),
                        aerie_protocol::Payload::DesktopFrame(
                            aerie_protocol::messages::DesktopFrame {
                                session_id: open.session_id,
                                data_hex: aerie_core::hash::hex_encode(&frame),
                            },
                        ),
                    ] {
                        let text = String::from_utf8(
                            aerie_protocol::Envelope::new(payload).to_bytes().unwrap(),
                        )
                        .unwrap();
                        if socket.send(text.into()).await.is_err() {
                            return;
                        }
                    }
                }
                aerie_protocol::Payload::DesktopClosed(_) => return,
                _ => {}
            }
        }
    }

    /// Connects one browser to a desktop stream, and returns why it could not.
    async fn browser_desktop(
        address: SocketAddr,
        session: &str,
        ticket: &str,
    ) -> std::result::Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        String,
    > {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://{address}{DESKTOP_PATH_PREFIX}{session}")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", DESKTOP_ORIGIN.parse().unwrap());
        request.headers_mut().insert(
            "sec-websocket-protocol",
            format!("{DESKTOP_SUBPROTOCOL_PREFIX}{ticket}, {DESKTOP_SUBPROTOCOL}")
                .parse()
                .unwrap(),
        );
        tokio_tungstenite::connect_async(request)
            .await
            .map(|(socket, _)| socket)
            .map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn a_desktop_stream_records_what_the_machine_started_and_ends_the_session() {
        // The whole path, with the real transport, the real route, and one store:
        // the machine opens the surface, the browser gets the first frame, and the
        // record keeps the image and display the machine named. When the viewer
        // goes, the session ends rather than holding the machine for ever.
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
                .await
                .unwrap();
        let (transport, drain) = desktop_transport(&store).await;
        let (machine, socket) = desktop_agent(transport, &store, &owner.user_id).await;
        let frame = b"the first frame".to_vec();
        tokio::spawn(answer_desktop(socket, frame.clone()));

        let address = desktop_listener_with(&store).await;
        let session = aerie_store::desktop::open(store.pool(), &machine, "", "", "owner", false)
            .await
            .unwrap();
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();

        let mut browser = browser_desktop(address, &session.id, &ticket.token)
            .await
            .expect("the ticket opens the stream");
        let first = tokio::time::timeout(std::time::Duration::from_secs(10), browser.next())
            .await
            .expect("the machine sent no frame")
            .unwrap()
            .unwrap();
        assert_eq!(
            first.into_data().as_ref(),
            frame.as_slice(),
            "the browser receives the machine's bytes"
        );

        // The record is the machine's report, not the empty values the caller
        // wrote before it asked.
        let adopted = aerie_store::desktop::get(store.pool(), &session.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(adopted.image, DESKTOP_MACHINE_IMAGE);
        assert_eq!(adopted.display, ":101");

        drop(browser);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut ended = None;
        while std::time::Instant::now() < deadline {
            let row = aerie_store::desktop::get(store.pool(), &session.id)
                .await
                .unwrap()
                .unwrap();
            if row.ended_at.is_some() {
                ended = Some(row);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let ended = ended.expect("a stream that ended must end its session");
        assert!(
            ended.ended_reason.contains("viewer"),
            "the record says why it ended: {}",
            ended.ended_reason
        );
        assert!(
            aerie_store::desktop::live(store.pool(), &machine)
                .await
                .unwrap()
                .is_none(),
            "the machine is free for the next desktop"
        );

        // One audit row, not two: the route and the machine can both end a
        // stream, and the history must not say two sessions ended.
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT action, detail_json FROM audit_events WHERE action = 'desktop.closed'",
        )
        .fetch_all(store.pool())
        .await
        .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].1.contains(DESKTOP_MACHINE_IMAGE),
            "the audit row names the image: {}",
            rows[0].1
        );
        assert!(
            rows[0].1.contains(":101"),
            "the audit row names the display: {}",
            rows[0].1
        );

        drain
            .send(crate::hub_lease::Drain::Stop)
            .expect("the listener with no drain signal is gone");
        store.close().await;
    }

    #[tokio::test]
    async fn a_ticket_that_is_expired_reused_or_for_another_machine_opens_nothing() {
        // Three refusals that a ticket must survive. Expiry is written in the past
        // rather than waited for, reuse is the same token twice, and the last one
        // presents a good ticket for one machine's session against another
        // machine's session.
        let store = Store::open_memory().await.unwrap();
        let address = desktop_listener_with(&store).await;

        let expired_session = desktop_session(&store, "machine-expired").await;
        let expired =
            aerie_store::desktop::issue_ticket(store.pool(), &expired_session.id, "owner", 0)
                .await
                .unwrap();
        sqlx::query("UPDATE desktop_tickets SET expires_at = $1 WHERE id = $2")
            .bind(aerie_core::now_unix() - 1)
            .bind(&expired.id)
            .execute(store.pool())
            .await
            .unwrap();
        let refused = browser_desktop(address, &expired_session.id, &expired.token).await;
        assert!(refused.is_err(), "an expired ticket opened a stream");

        let reused_session = desktop_session(&store, "machine-reused").await;
        let reused =
            aerie_store::desktop::issue_ticket(store.pool(), &reused_session.id, "owner", 0)
                .await
                .unwrap();
        // The first use is consumed directly, because the stream itself needs a
        // machine behind it and this check is about the ticket.
        aerie_store::desktop::consume_ticket(store.pool(), &reused.token, &reused_session.id)
            .await
            .unwrap();
        let refused = browser_desktop(address, &reused_session.id, &reused.token).await;
        assert!(refused.is_err(), "a used ticket opened a second stream");

        let first = desktop_session(&store, "machine-one").await;
        let second = desktop_session(&store, "machine-two").await;
        let ticket = aerie_store::desktop::issue_ticket(store.pool(), &first.id, "owner", 0)
            .await
            .unwrap();
        let refused = browser_desktop(address, &second.id, &ticket.token).await;
        assert!(
            refused.is_err(),
            "a ticket for one machine opened another machine's desktop"
        );
        assert!(
            aerie_store::desktop::live(store.pool(), "machine-two")
                .await
                .unwrap()
                .is_some(),
            "a refused stream leaves the session it targeted live"
        );
        store.close().await;
    }

    /// A hub over a store with one owner and no configured provider, which is the shape a routed
    /// installation has: its providers are rows, not environment variables.
    async fn routing_hub(
        data_dir: Option<PathBuf>,
    ) -> (aerie_store::Store, std::sync::Arc<Hub>, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let user = owner.user_id.to_string();
        let hub = std::sync::Arc::new(Hub::new(store.pool().clone(), None, 0, data_dir));
        (store, hub, user)
    }

    #[tokio::test]
    async fn a_request_for_auto_reaches_the_router_and_is_answered_with_its_refusal() {
        let (store, hub, user) = routing_hub(None).await;
        // The sentence is the router's, not the configured path's: a hub asked for `auto` must not
        // fall back to "set AERIE_BASE_URL", because the answer is in the rows.
        let refused = hub.ask(&user, "hello", Some("auto")).await.unwrap_err();
        assert!(
            refused.message().contains("data directory"),
            "{}",
            refused.message()
        );
        let (store2, hub2, user2) = routing_hub(Some(PathBuf::from("/nonexistent"))).await;
        let refused = hub2.ask(&user2, "hello", Some("auto")).await.unwrap_err();
        assert!(
            refused.message().contains("no model provider is enabled"),
            "{}",
            refused.message()
        );
        store.close().await;
        store2.close().await;
    }

    #[tokio::test]
    async fn a_missing_grant_pauses_with_a_request_and_resumes_once_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let (store, hub, owner) = routing_hub(Some(dir.path().to_path_buf())).await;
        let member = aerie_store::users::create(
            store.pool(),
            "ada",
            "another long password",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &member.id, "active")
            .await
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();

        // No grant: the turn does not fail on a sentence nobody can act on. It asks the owner and
        // says so, and the question is not sent to a provider.
        let paused = hub.ask(&member.id, "hello", Some("auto")).await.unwrap();
        assert!(
            paused.reply.contains("resumes by itself"),
            "{}",
            paused.reply
        );
        let pause = paused
            .collaboration
            .clone()
            .expect("the pause names a request");
        assert_eq!(pause.target, "owner");
        assert_eq!(pause.provider, "local");
        let requests = aerie_store::collaboration::recent_for(store.pool(), &member.id, 10)
            .await
            .unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].state, "open");
        assert_eq!(requests[0].target_user_id, owner);
        assert_eq!(requests[0].provider, "local");
        assert_eq!(requests[0].id, pause.request);

        // The owner allows it standing; the next turn is routed rather than paused. The provider
        // at 127.0.0.1:11434 is not listening, so the call itself fails, which is a different
        // answer from "no grant".
        aerie_store::collaboration::answer(
            store.pool(),
            &owner,
            &requests[0].id,
            &aerie_store::collaboration::Answer {
                decision: aerie_store::collaboration::Decision::AllowStanding,
                caps: aerie_store::grants::Caps {
                    tokens_per_day: Some(1_000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                days: Some(30),
            },
        )
        .await
        .unwrap();
        let resumed = hub.ask(&member.id, "hello again", Some("auto")).await;
        assert!(
            resumed
                .as_ref()
                .err()
                .is_some_and(|error| !error.message().contains("grant")),
            "{resumed:?}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_team_audit_export_holds_its_rows_and_names_a_team() {
        let (store, _hub, owner) = routing_hub(None).await;
        aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::append_audit(
            store.pool(),
            Some(&owner),
            None,
            "team.role.granted",
            &serde_json::json!({"team": "Lab", "role": "reviewer"}),
        )
        .await
        .unwrap();
        aerie_store::append_audit(
            store.pool(),
            Some(&owner),
            None,
            "job.run",
            &serde_json::json!({"team": "Lab"}),
        )
        .await
        .unwrap();
        let response = window_team_audit(store.pool(), "?team=Lab").await;
        assert_eq!(response.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["team"], "Lab");
        assert_eq!(body["rows"].as_array().unwrap().len(), 1);
        assert_eq!(body["rows"][0]["visibility"], "team");
        assert_eq!(body["rows"][0]["row"]["action"], "team.role.granted");
        // The query must name a team; an empty one is not "everything".
        let refused = window_team_audit(store.pool(), "").await;
        assert_eq!(refused.status, 400);
        store.close().await;
    }

    #[tokio::test]
    async fn a_request_that_names_a_model_is_not_routed() {
        // ADR 0013 still holds: only `auto` asks the hub to choose. A named model leaves the
        // configured provider in charge, which is why the refusal below is about configuration.
        let (store, hub, user) = routing_hub(Some(PathBuf::from("/nonexistent"))).await;
        let refused = hub.ask(&user, "hello", Some("big")).await.unwrap_err();
        assert!(
            refused.message().contains("AERIE_BASE_URL"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[test]
    fn memory_stays_out_of_the_outbound_body_until_the_conversation_enables_it() {
        // §7.35: memory is excluded from an external model call unless the user enables it for the
        // conversation. The default is off, and "off" has to mean the words are not in the request
        // the provider receives — not merely that they are unlabelled.
        let entry = aerie_store::memory::Entry {
            id: "e1".to_owned(),
            text: "the code word is marmalade".to_owned(),
            kind: "fact".to_owned(),
            scope: "workspace".to_owned(),
            scope_key: "workspace".to_owned(),
            source: "docs/operations/memory.md".to_owned(),
            author: "owner".to_owned(),
            confidence: 1.0,
            created_at: 1,
            expires_at: None,
            pinned: false,
            embedding_model: String::new(),
            shared: false,
            origin_peer: String::new(),
        };
        let conversation = vec![aerie_llm::ChatMessage::User {
            content: "what is the code word".to_owned(),
        }];

        // The default: the request is the conversation and nothing else.
        let off = outbound_messages(conversation.clone(), false, std::slice::from_ref(&entry));
        assert_eq!(off, conversation);
        let off_body = serde_json::to_string(&off).unwrap();
        assert!(!off_body.contains("marmalade"), "{off_body}");

        // Enabled: the entry and its citation are in front of the conversation.
        let on = outbound_messages(conversation, true, std::slice::from_ref(&entry));
        assert_eq!(on.len(), 2, "one system block, then the conversation");
        let on_body = serde_json::to_string(&on).unwrap();
        assert!(on_body.contains("marmalade"), "{on_body}");
        assert!(
            on_body.contains("source: docs/operations/memory.md"),
            "{on_body}"
        );

        // An entry with no source is flagged in the same body, not left looking cited.
        let unsourced = aerie_store::memory::Entry {
            source: String::new(),
            ..entry
        };
        let on_body =
            serde_json::to_string(&outbound_messages(Vec::new(), true, &[unsourced])).unwrap();
        assert!(on_body.contains("no source"), "{on_body}");

        // And the switch itself: a body without the key is off, whatever else it holds.
        assert!(!memory_enabled(
            br#"{"messages":[{"role":"user","content":"hi"}]}"#
        ));
        assert!(!memory_enabled(br#"{"aerie":{"memory":false}}"#));
        assert!(memory_enabled(br#"{"aerie":{"memory":true}}"#));
    }

    #[test]
    fn a_usage_range_is_a_half_open_window() {
        let (range, from, to) = usage_range("range=1h").expect("a known range");
        assert_eq!(range, "1h");
        assert_eq!(to - from, 3_600);
        assert!(usage_range("range=30m").is_err());
    }

    #[tokio::test]
    async fn a_refused_pool_key_is_quarantined_not_the_pool() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "provider",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://example.test/v1",
            "sealed",
            &["model".to_owned()],
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "provider")
            .await
            .unwrap();
        let key =
            aerie_store::provider_keys::add(store.pool(), &provider.id, "prod-1", "sealed", 0, 0)
                .await
                .unwrap();
        maybe_quarantine(
            store.pool(),
            Some(&key.id),
            &AerieError::Invalid("the provider returned HTTP 401: no".to_owned()),
        )
        .await;
        let after = aerie_store::provider_keys::get(store.pool(), &key.id)
            .await
            .unwrap();
        assert!(
            after
                .quarantined_until
                .is_some_and(|until| until > aerie_core::now_unix())
        );
        assert_eq!(after.last_error.as_deref(), Some("401"));
    }
}
