//! The agent listener.
//!
//! The hub never dials an agent. Every connection is outbound from the agent,
//! so a compromised network position cannot open a port that does not exist.
//!
//! The handshake is fixed:
//!
//! 1. The agent presents a credential in the `Authorization` header of the
//!    upgrade request: a one-time enrolment token, or a machine identifier and
//!    its secret.
//! 2. The agent sends `hello` with the machine facts.
//! 3. The hub enrols the machine, or verifies the secret, and refuses on any
//!    failure before it sends anything else.
//! 4. On enrolment the hub sends a receipt frame that holds the new secret, then
//!    `welcome`. A returning agent receives `welcome` only.
//! 5. The agent sends `heartbeat` frames. The hub closes a session that goes
//!    quiet for three intervals.
//!
//! Transport security is the network layer in this phase: loopback until the
//! guided installer issues certificates. The listener refuses a non-loopback
//! address unless the caller passes `--allow-remote`, so a plaintext port is
//! never exposed by accident.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aerie_core::{AerieError, MachineId, Result};
use aerie_protocol::enrolment::EnrolmentReceipt;
use aerie_protocol::messages::{Heartbeat, Payload, RejectReason, Rejected, Welcome};
use aerie_protocol::{Envelope, PROTOCOL_VERSION};
use aerie_store::Store;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

use crate::session::{FrameRefusal, SessionRegistry};

/// The header that carries the credential.
pub const AUTH_HEADER: &str = "authorization";

/// The scheme for a one-time enrolment token.
pub const ENROL_SCHEME: &str = "Aerie-Enrol";

/// The scheme for a returning machine.
pub const MACHINE_SCHEME: &str = "Aerie";

/// How long the hub waits for the first frame.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);

/// How many heartbeat intervals a silent session may miss.
const MISSED_HEARTBEATS: u32 = 3;

/// The state that a connection needs.
#[derive(Debug)]
pub struct HubContext {
    /// The store.
    pub store: Store,
    /// The live sessions.
    pub registry: SessionRegistry,
    /// The Ed25519 approval public key, in hex, that the agent pins.
    pub approval_public_key: String,
    /// The heartbeat interval that the hub asks for.
    pub heartbeat_interval_secs: u32,
}

/// The credential that the upgrade request carried.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Credential {
    /// A one-time enrolment token and the attempt identifier of the agent.
    Enrol {
        /// The one-time token.
        token: String,
        /// The identifier that the agent keeps for every retry of this enrolment.
        attempt: String,
    },
    /// A machine identifier and its secret.
    Machine(MachineId, String),
}

impl Credential {
    /// Parses an `Authorization` header value.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the scheme is unknown or a field is
    /// missing. The reason is deliberately coarse: a caller learns that the
    /// credential is wrong, not which part.
    pub fn parse(value: &str) -> Result<Self> {
        let (scheme, rest) = value
            .split_once(' ')
            .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
        let rest = rest.trim();
        match scheme {
            ENROL_SCHEME => {
                let (token, attempt) = rest
                    .split_once(':')
                    .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
                Ok(Self::Enrol {
                    token: token.to_owned(),
                    attempt: attempt.to_owned(),
                })
            }
            MACHINE_SCHEME => {
                let (id, secret) = rest
                    .split_once(':')
                    .ok_or_else(|| AerieError::Invalid("the credential is malformed".to_owned()))?;
                let machine_id = MachineId::parse(id)?;
                Ok(Self::Machine(machine_id, secret.to_owned()))
            }
            _ => Err(AerieError::Invalid(
                "the credential is malformed".to_owned(),
            )),
        }
    }
}

/// Serves agent connections until the listener stops.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the socket cannot be accepted. A single
/// failed connection is logged and does not stop the listener.
pub async fn serve(listener: TcpListener, context: Arc<HubContext>) -> Result<()> {
    loop {
        let (stream, peer) = listener
            .accept()
            .await
            .map_err(|e| AerieError::Storage(format!("accept: {e}")))?;
        let context = Arc::clone(&context);
        tokio::spawn(async move {
            if let Err(error) = handle(stream, context).await {
                tracing::warn!(peer = %peer, error = %error, "agent connection ended");
            }
        });
    }
}

// The upgrade callback signature is fixed by the library, so the size of its
// error type is not ours to choose.
#[allow(clippy::result_large_err)]
async fn handle(stream: TcpStream, context: Arc<HubContext>) -> Result<()> {
    let seen: Arc<Mutex<Option<Credential>>> = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&seen);
    let callback = move |request: &Request,
                         response: Response|
          -> std::result::Result<Response, ErrorResponse> {
        let value = request
            .headers()
            .get(AUTH_HEADER)
            .and_then(|value| value.to_str().ok());
        let Some(value) = value else {
            return Err(refuse("missing credential"));
        };
        match Credential::parse(value) {
            Ok(credential) => {
                if let Ok(mut slot) = capture.lock() {
                    *slot = Some(credential);
                }
                Ok(response)
            }
            Err(_) => Err(refuse("malformed credential")),
        }
    };

    let mut socket = tokio_tungstenite::accept_hdr_async(stream, callback)
        .await
        .map_err(|e| AerieError::Protocol(format!("upgrade: {e}")))?;

    let credential = seen
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .ok_or_else(|| AerieError::Invalid("missing credential".to_owned()))?;

    let first = tokio::time::timeout(FIRST_FRAME_TIMEOUT, socket.next())
        .await
        .map_err(|_| AerieError::Protocol("no hello frame".to_owned()))?;
    let Some(Ok(Message::Text(text))) = first else {
        return Err(AerieError::Protocol(
            "the first frame is not text".to_owned(),
        ));
    };
    let envelope = match Envelope::from_bytes(text.as_bytes()) {
        Ok(envelope) => envelope,
        Err(error) => {
            reject(
                &mut socket,
                RejectReason::VersionIncompatible,
                &error.to_string(),
            )
            .await?;
            return Ok(());
        }
    };
    let Payload::Hello(hello) = envelope.message.clone() else {
        reject(
            &mut socket,
            RejectReason::UnknownMachine,
            "the first message must be hello",
        )
        .await?;
        return Ok(());
    };

    let mut returning = true;
    let (machine_id, receipt) = match credential {
        Credential::Enrol { token, attempt } => {
            let enrolled = aerie_store::enrolment::enrol_machine(
                context.store.pool(),
                &token,
                &attempt,
                &aerie_store::enrolment::EnrolRequest {
                    hostname: hello.hostname.clone(),
                    os: hello.os.clone(),
                    arch: hello.arch.clone(),
                    agent_version: hello.agent_version.clone(),
                    integrity_hash: None,
                },
            )
            .await;
            let Ok(enrolled) = enrolled else {
                reject(
                    &mut socket,
                    RejectReason::BadEnrolmentToken,
                    "the enrolment token is expired, spent, or unknown",
                )
                .await?;
                return Ok(());
            };
            aerie_store::append_audit(
                context.store.pool(),
                None,
                None,
                "machine.enrolled",
                &serde_json::json!({
                    "machine_id": enrolled.machine_id.to_string(),
                    "hostname": hello.hostname,
                }),
            )
            .await?;
            returning = false;
            if enrolled.reclaimed {
                tracing::info!(
                    machine_id = %enrolled.machine_id,
                    "an earlier enrolment was reclaimed by a retry"
                );
            }
            (
                enrolled.machine_id,
                Some(EnrolmentReceipt {
                    machine_id: enrolled.machine_id,
                    secret: enrolled.secret,
                }),
            )
        }
        Credential::Machine(machine_id, secret) => {
            let ok = aerie_store::enrolment::verify_machine_secret(
                context.store.pool(),
                &machine_id,
                &secret,
            )
            .await?;
            if !ok {
                reject(
                    &mut socket,
                    RejectReason::UnknownMachine,
                    "the machine is unknown, revoked, or the secret is wrong",
                )
                .await?;
                return Ok(());
            }
            (machine_id, None)
        }
    };

    if let Some(receipt) = receipt {
        socket
            .send(Message::Text(receipt.to_frame()?.into()))
            .await
            .map_err(|e| AerieError::Protocol(format!("send receipt: {e}")))?;
    }

    let handle = context.registry.attach(&machine_id)?;
    if handle.evicted {
        tracing::info!(machine_id = %machine_id, "an earlier session was replaced");
    }
    // An enrolment connection leaves the row `pending` until the agent comes
    // back with its secret. That is what lets a failed enrolment be reclaimed
    // instead of leaving an orphan.
    if returning {
        aerie_store::jobs::touch_machine(context.store.pool(), &machine_id).await?;
    }

    let welcome = Envelope {
        protocol: PROTOCOL_VERSION,
        request_id: envelope.request_id,
        message: Payload::Welcome(Welcome {
            hub_version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: PROTOCOL_VERSION,
            machine_id,
            heartbeat_interval_secs: context.heartbeat_interval_secs,
            approval_public_key: context.approval_public_key.clone(),
            capabilities: aerie_policy::CapabilitySet::baseline().names(),
        }),
    };
    socket
        .send(Message::Text(
            String::from_utf8_lossy(&welcome.to_bytes()?)
                .into_owned()
                .into(),
        ))
        .await
        .map_err(|e| AerieError::Protocol(format!("send welcome: {e}")))?;
    tracing::info!(machine_id = %machine_id, epoch = handle.epoch, "agent session open");

    let quiet = Duration::from_secs(
        u64::from(context.heartbeat_interval_secs) * u64::from(MISSED_HEARTBEATS),
    );
    let outcome = session_loop(&mut socket, &context, &handle, quiet).await;
    context.registry.detach(&handle)?;
    tracing::info!(machine_id = %machine_id, epoch = handle.epoch, "agent session closed");
    outcome
}

async fn session_loop(
    socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>,
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    quiet: Duration,
) -> Result<()> {
    loop {
        let frame = tokio::time::timeout(quiet, socket.next()).await;
        let frame = match frame {
            Ok(frame) => frame,
            Err(_) => {
                tracing::warn!(machine_id = %handle.machine_id, "session went quiet");
                return Ok(());
            }
        };
        let Some(frame) = frame else {
            return Ok(());
        };
        let frame = frame.map_err(|e| AerieError::Protocol(format!("read frame: {e}")))?;
        match frame {
            Message::Text(text) => {
                let envelope = match Envelope::from_bytes(text.as_bytes()) {
                    Ok(envelope) => envelope,
                    Err(error) => {
                        tracing::warn!(error = %error, "malformed frame dropped");
                        continue;
                    }
                };
                match context.registry.check_frame(handle, envelope.request_id) {
                    Ok(()) => {}
                    Err(FrameRefusal::Stale) => return Ok(()),
                    Err(FrameRefusal::Replay) => {
                        tracing::warn!(request_id = %envelope.request_id, "replayed frame dropped");
                        continue;
                    }
                }
                match envelope.message {
                    Payload::Heartbeat(heartbeat) => {
                        on_heartbeat(context, handle, &heartbeat).await?;
                    }
                    Payload::Hello(_) => {
                        tracing::warn!("a second hello in one session; dropped");
                    }
                    other => {
                        tracing::warn!(family = ?std::mem::discriminant(&other), "message family not handled yet");
                    }
                }
            }
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
            Message::Close(_) => return Ok(()),
            Message::Frame(_) => {}
        }
    }
}

async fn on_heartbeat(
    context: &Arc<HubContext>,
    handle: &crate::session::SessionHandle,
    heartbeat: &Heartbeat,
) -> Result<()> {
    let machine_id = MachineId::parse(&handle.machine_id)?;
    aerie_store::jobs::touch_machine(context.store.pool(), &machine_id).await?;
    let _ = heartbeat;
    Ok(())
}

async fn reject(
    socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>,
    reason: RejectReason,
    message: &str,
) -> Result<()> {
    let envelope = Envelope::new(Payload::Rejected(Rejected {
        reason,
        message: message.to_owned(),
    }));
    let _ = socket
        .send(Message::Text(
            String::from_utf8_lossy(&envelope.to_bytes()?)
                .into_owned()
                .into(),
        ))
        .await;
    let _ = socket.close(None).await;
    Ok(())
}

fn refuse(reason: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(reason.to_owned()));
    *response.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
    response
}

/// Binds the listener.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a non-loopback address is requested
/// without `allow_remote`.
pub async fn bind(address: &str, allow_remote: bool) -> Result<TcpListener> {
    let parsed: std::net::SocketAddr = address
        .parse()
        .map_err(|e| AerieError::Config(format!("bad listen address: {e}")))?;
    if !parsed.ip().is_loopback() && !allow_remote {
        return Err(AerieError::Config(
            "a plaintext listener must stay on loopback; use the guided installer for a remote bind"
                .to_owned(),
        ));
    }
    TcpListener::bind(parsed)
        .await
        .map_err(|e| AerieError::Storage(format!("bind {address}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_enrolment_credential_parses() {
        assert_eq!(
            Credential::parse("Aerie-Enrol abc:a1").unwrap(),
            Credential::Enrol {
                token: "abc".to_owned(),
                attempt: "a1".to_owned(),
            }
        );
    }

    #[test]
    fn a_machine_credential_parses() {
        let id = MachineId::new();
        let parsed = Credential::parse(&format!("Aerie {id}:deadbeef")).unwrap();
        assert_eq!(parsed, Credential::Machine(id, "deadbeef".to_owned()));
    }

    #[test]
    fn a_malformed_credential_is_refused() {
        assert!(Credential::parse("Bearer abc").is_err());
        assert!(Credential::parse("Aerie-no-space").is_err());
        assert!(Credential::parse("Aerie not-a-uuid:secret").is_err());
        assert!(Credential::parse("Aerie no-colon").is_err());
        assert!(Credential::parse("Aerie-Enrol abc").is_err());
    }

    #[tokio::test]
    async fn a_remote_plaintext_bind_is_refused() {
        let error = bind("0.0.0.0:0", false).await.err();
        assert!(error.is_some());
    }

    #[tokio::test]
    async fn a_loopback_bind_is_allowed() {
        assert!(bind("127.0.0.1:0", false).await.is_ok());
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use aerie_core::UserId;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    /// The attempt identifier that a retrying agent keeps.
    const ATTEMPT: &str = "attempt-for-tests";

    async fn context() -> (Arc<HubContext>, Store, UserId) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
                .await
                .unwrap();
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry: SessionRegistry::new(),
            approval_public_key: "00".repeat(32),
            heartbeat_interval_secs: 5,
        });
        (context, store, owner.user_id)
    }

    fn text(envelope: &Envelope) -> Message {
        let bytes = envelope.to_bytes().unwrap();
        Message::Text(String::from_utf8_lossy(&bytes).into_owned().into())
    }

    fn heartbeat() -> Envelope {
        Envelope::new(Payload::Heartbeat(Heartbeat {
            sent_at: aerie_core::now_unix(),
            integrity_hash: "00".repeat(32),
            load1: 0.1,
        }))
    }

    fn hello() -> Envelope {
        Envelope::new(Payload::Hello(aerie_protocol::messages::Hello {
            agent_version: "0.0.0".to_owned(),
            machine_id: None,
            hostname: "host-a".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            capabilities: vec![],
        }))
    }

    async fn connect(
        address: std::net::SocketAddr,
        credential: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        let mut request = format!("ws://{address}/agent")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(AUTH_HEADER, credential.parse().unwrap());
        let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        socket
    }

    async fn next_text(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> String {
        let frame = socket.next().await.unwrap().unwrap();
        frame.into_text().unwrap().to_string()
    }

    async fn enrolled(address: std::net::SocketAddr, token: &str) -> (MachineId, String) {
        let mut socket = connect(address, &format!("Aerie-Enrol {token}:{ATTEMPT}")).await;
        socket.send(text(&hello())).await.unwrap();
        let receipt = EnrolmentReceipt::from_frame(&next_text(&mut socket).await).unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(welcome.message, Payload::Welcome(_)));
        (receipt.machine_id, receipt.secret)
    }

    #[tokio::test]
    async fn an_agent_enrols_then_reconnects_with_its_secret() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        assert_eq!(secret.len(), 64);

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let welcome = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        match welcome.message {
            Payload::Welcome(body) => assert_eq!(body.machine_id, machine_id),
            other => panic!("expected welcome, got {other:?}"),
        }

        socket.send(text(&heartbeat())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(context.registry.len().unwrap(), 1);

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_retry_reclaims_the_enrolment_instead_of_orphaning_it() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (first_id, first_secret) = enrolled(address, &token.token).await;
        // The agent never read the receipt. A retry with the same token on the
        // same host reclaims the row instead of creating a second machine.
        let (second_id, second_secret) = enrolled(address, &token.token).await;
        assert_eq!(second_id, first_id);
        assert_ne!(second_secret, first_secret);

        let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(machines, 1);

        // The old secret is dead, so the retry did not leave two live keys.
        let mut stale = connect(address, &format!("Aerie {first_id}:{first_secret}")).await;
        stale.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut stale).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::UnknownMachine,
                ..
            })
        ));

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_enrolled_machine_starts_pending() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = ?")
            .bind(machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "pending");

        let mut socket = connect(address, &format!("Aerie {machine_id}:{secret}")).await;
        socket.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = ?")
            .bind(machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "active");

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_wrong_secret_is_refused() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, _secret) = enrolled(address, &token.token).await;

        let mut socket = connect(address, &format!("Aerie {machine_id}:{}", "00".repeat(32))).await;
        socket.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::UnknownMachine,
                ..
            })
        ));
        assert!(context.registry.is_empty().unwrap());

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_token_is_refused() {
        let (context, store, _owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let mut socket = connect(
            address,
            &format!("Aerie-Enrol {}:{ATTEMPT}", "ab".repeat(32)),
        )
        .await;
        socket.send(text(&hello())).await.unwrap();
        let reply = Envelope::from_bytes(next_text(&mut socket).await.as_bytes()).unwrap();
        assert!(matches!(
            reply.message,
            Payload::Rejected(Rejected {
                reason: RejectReason::BadEnrolmentToken,
                ..
            })
        ));

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_connection_without_a_credential_is_refused() {
        let (context, store, _owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let request = format!("ws://{address}/agent")
            .into_client_request()
            .unwrap();
        assert!(tokio_tungstenite::connect_async(request).await.is_err());

        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_session_replaces_the_first() {
        let (context, store, owner) = context().await;
        let listener = bind("127.0.0.1:0", false).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(listener, Arc::clone(&context)));

        let token = aerie_store::enrolment::issue_token(store.pool(), &owner, 600)
            .await
            .unwrap();
        let (machine_id, secret) = enrolled(address, &token.token).await;
        let credential = format!("Aerie {machine_id}:{secret}");

        let mut first = connect(address, &credential).await;
        first.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut first).await;

        let mut second = connect(address, &credential).await;
        second.send(text(&hello())).await.unwrap();
        let _ = next_text(&mut second).await;

        // The first session is stale, so its next frame ends it.
        let _ = first.send(text(&heartbeat())).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(context.registry.len().unwrap(), 1);

        server.abort();
        store.close().await;
    }
}
