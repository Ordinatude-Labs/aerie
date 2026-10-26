//! The OpenAI-compatible API for the fleet.
//!
//! One listener serves `POST /v1/chat/completions` behind an API key and
//! `GET /healthz` without one. The HTTP parsing is hand written over
//! [`tokio::net::TcpStream`], in the same style as the provider client.
//!
//! The listener stays on loopback by default. A non-loopback address needs
//! TLS, because a plaintext API key crosses the network where any hop can read
//! it.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aerie_core::{AerieError, Result};
use aerie_llm::Config;
use aerie_openai_api::{
    ApiError, ApiErrorCode, ChatCompletion, MAX_BODY_BYTES, RequestError, parse_request,
};
use aerie_store::Store;
use serde_json::json;
use sqlx::SqlitePool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// The chat path. A request to another path is not found.
const CHAT_PATH: &str = "/v1/chat/completions";

/// The health path. It takes no key.
pub const HEALTH_PATH: &str = "/healthz";

/// The largest request head that the listener reads.
const MAX_HEAD_BYTES: usize = 16 * 1024;

/// The time allowed to read one request.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The reply identifiers are unique within one process.
static REPLY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The reply source that the listener calls after it checks a caller.
///
/// The listener takes this trait, so a test injects a fake and needs no store
/// and no provider.
pub trait Api: Send + Sync {
    /// Returns the user id for a token, or `None` when the token is not valid.
    fn user_for_token(&self, token: &str) -> impl Future<Output = Result<Option<String>>> + Send;

    /// Asks one question for an authenticated user and returns the reply.
    fn ask(&self, user_id: &str, prompt: &str) -> impl Future<Output = Result<String>> + Send;

    /// Returns the configured model name that a reply reports.
    fn model(&self) -> &str;
}

/// The production implementation: the store for keys and the provider for
/// replies.
struct Hub {
    pool: SqlitePool,
    broker: crate::broker::Broker,
    config: Config,
}

impl Hub {
    fn new(pool: SqlitePool, config: Config) -> Self {
        Self {
            pool,
            broker: crate::broker::Broker::new(),
            config,
        }
    }
}

impl Api for Hub {
    async fn user_for_token(&self, token: &str) -> Result<Option<String>> {
        aerie_store::api_keys::verify(&self.pool, token).await
    }

    async fn ask(&self, user_id: &str, prompt: &str) -> Result<String> {
        // The provider context owns its configuration, and a secret key is not
        // `Clone`, so each turn builds one from the configured values.
        let config = Config {
            base_url: self.config.base_url.clone(),
            api_key: aerie_llm::SecretKey::new(self.config.api_key.expose()),
            model: self.config.model.clone(),
        };
        let provider = crate::provider::Context {
            broker: &self.broker,
            key: crate::broker::InstanceKey::new("api", "configured"),
            pace: crate::broker::Pace::default(),
            config,
        };
        let context = crate::ask::Context {
            provider: &provider,
            pool: &self.pool,
            owner_user_id: user_id,
        };
        crate::ask::ask(&context, None, prompt.to_owned()).await
    }

    fn model(&self) -> &str {
        &self.config.model
    }
}

/// One HTTP response that the listener writes.
struct Response {
    status: u16,
    body: Vec<u8>,
}

/// Starts the API listener and runs until the process stops.
///
/// The model name in a request is ignored; the configured provider model is
/// used.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the address does not parse, a remote
/// address has no TLS, or the TLS files do not load, and
/// [`AerieError::Storage`] when the listener cannot bind.
pub async fn serve(
    store: &Store,
    address: &str,
    config: Config,
    tls: Option<crate::tls::Config>,
) -> Result<()> {
    let parsed: SocketAddr = address
        .parse()
        .map_err(|e| AerieError::Config(format!("bad listen address: {e}")))?;
    require_tls_for_remote(parsed, tls.is_some())?;
    let tls = match tls {
        Some(config) => {
            // rustls has no default provider until one is installed. The agent
            // listener installs it too, and a second install is not an error.
            let _ = rustls::crypto::ring::default_provider().install_default();
            Some(Arc::new(crate::tls::load(&config)?))
        }
        None => None,
    };
    let listener = TcpListener::bind(parsed)
        .await
        .map_err(|e| AerieError::Storage(format!("bind {address}: {e}")))?;
    let local = listener
        .local_addr()
        .map_err(|e| AerieError::Storage(format!("listen address: {e}")))?;
    tracing::info!(
        address = %local,
        tls = tls.is_some(),
        "OpenAI-compatible API listener started"
    );
    serve_listener(
        listener,
        Arc::new(Hub::new(store.pool().clone(), config)),
        tls,
    )
    .await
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
) -> Result<()> {
    let acceptor = tls.map(TlsAcceptor::from);
    loop {
        let (stream, peer) = listener
            .accept()
            .await
            .map_err(|e| AerieError::Storage(format!("accept: {e}")))?;
        let state = Arc::clone(&state);
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            match acceptor {
                Some(acceptor) => match acceptor.accept(stream).await {
                    Ok(stream) => exchange(stream, state).await,
                    Err(error) => tracing::warn!(%peer, %error, "the TLS handshake failed"),
                },
                None => exchange(stream, state).await,
            }
        });
    }
}

/// Reads one request, writes one response, and closes the connection.
async fn exchange<A: Api, S>(mut stream: S, state: Arc<A>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let response = match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(raw)) => handle(&*state, &raw).await,
        Ok(Err(response)) => response,
        Err(_) => error_response(
            ApiErrorCode::InvalidRequest,
            "the request was not complete in time",
        ),
    };
    if let Err(error) = write_response(&mut stream, &response).await {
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

/// Handles one complete request.
async fn handle<A: Api>(state: &A, raw: &[u8]) -> Response {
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

    if path == HEALTH_PATH {
        if method != "GET" {
            return method_not_allowed("use GET for the health check");
        }
        return json_response(200, &json!({"status": "ok"}));
    }
    if path != CHAT_PATH {
        return error_response(ApiErrorCode::NotFound, "no such path");
    }
    if method != "POST" {
        return method_not_allowed("use POST for /v1/chat/completions");
    }
    let Some(token) = bearer_token(lines) else {
        return error_response(ApiErrorCode::InvalidApiKey, "the API key is missing");
    };
    let user_id = match state.user_for_token(&token).await {
        Ok(Some(user_id)) => user_id,
        Ok(None) => {
            return error_response(ApiErrorCode::InvalidApiKey, "the API key is not valid");
        }
        Err(error) => {
            tracing::error!(%error, "cannot check the API key");
            return error_response(ApiErrorCode::Internal, "the API key check failed");
        }
    };

    let body = &raw[end..];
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

    match state.ask(&user_id, &prompt).await {
        Ok(reply) => json_response(200, &completion(state.model(), reply)),
        Err(error) => {
            tracing::error!(%error, "the chat turn failed");
            error_response(ApiErrorCode::Internal, "the chat turn failed")
        }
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
fn bearer_token<'a>(mut lines: impl Iterator<Item = &'a str>) -> Option<String> {
    lines.find_map(|line| {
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

/// Builds one completion with a unique identifier.
fn completion(model: &str, reply: String) -> ChatCompletion {
    let count = REPLY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    ChatCompletion::new(format!("chatcmpl-{created}-{count}"), model, created, reply)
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
    Response { status, body }
}

/// Writes one response and closes the connection.
async fn write_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    response: &Response,
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        reason(response.status),
        response.body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&response.body).await?;
    stream.flush().await?;
    stream.shutdown().await
}

/// Returns the reason phrase for a status.
const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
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

    use super::*;

    struct Fake {
        prompts: Mutex<Vec<(String, String)>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                prompts: Mutex::new(Vec::new()),
            }
        }
    }

    impl Api for Fake {
        async fn user_for_token(&self, token: &str) -> Result<Option<String>> {
            if token == "test-token" {
                Ok(Some("user-1".to_owned()))
            } else {
                Ok(None)
            }
        }

        async fn ask(&self, user_id: &str, prompt: &str) -> Result<String> {
            self.prompts
                .lock()
                .unwrap()
                .push((user_id.to_owned(), prompt.to_owned()));
            Ok("the reply".to_owned())
        }

        fn model(&self) -> &str {
            "test-model"
        }
    }

    async fn start() -> (SocketAddr, Arc<Fake>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(Fake::new());
        tokio::spawn(serve_listener(listener, Arc::clone(&state), None));
        (address, state)
    }

    async fn send(address: SocketAddr, head: &str, body: &[u8]) -> (u16, serde_json::Value) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let end = head_end(&raw).unwrap();
        let head = std::str::from_utf8(&raw[..end]).unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, serde_json::from_slice(&raw[end..]).unwrap())
    }

    fn head(method: &str, path: &str, token: Option<&str>, length: usize) -> String {
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        format!(
            "{method} {path} HTTP/1.1\r\nHost: test\r\n{auth}Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        )
    }

    const BODY: &[u8] = br#"{"model":"ignored","messages":[{"role":"user","content":"hi"}]}"#;

    #[tokio::test]
    async fn a_request_without_a_key_is_refused() {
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
    async fn a_stream_request_is_refused() {
        let (address, _) = start().await;
        let body = br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"stream":true}"#;
        let (status, body) = send(
            address,
            &head("POST", CHAT_PATH, Some("test-token"), body.len()),
            body,
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"]["message"], "streaming is not implemented");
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
}
