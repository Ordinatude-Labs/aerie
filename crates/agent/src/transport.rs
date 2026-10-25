//! The connection to the hub.
//!
//! The agent dials out and never listens, so a hub-side network position cannot
//! reach a port that does not exist. The connection is retried forever with
//! exponential backoff and jitter, because an agent that gives up is a machine
//! that silently leaves the fleet.
//!
//! The identity file holds the machine identifier and its secret. It is written
//! with mode `0600` and read with a mode check, so a copied file is noticed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aerie_core::{AerieError, MachineId, Result};
use aerie_policy::CapabilitySet;
use aerie_protocol::Envelope;
use aerie_protocol::enrolment::EnrolmentReceipt;
use aerie_protocol::messages::{Heartbeat, Hello, Payload, Rejected, Welcome};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::config::AgentConfig;

/// The file that holds the machine identifier and its secret.
pub const IDENTITY_FILE: &str = "machine.json";

/// The file that holds the enrolment attempt identifier.
///
/// The value must survive a restart and every retry of the same enrolment, so it
/// lives in a file rather than in memory. It is not a secret, but the same rules
/// apply because it names one installation.
pub const ATTEMPT_FILE: &str = "enrolment-attempt";

/// The header that carries the credential.
const AUTH_HEADER: &str = "authorization";

/// The schemes, matching the hub.
const ENROL_SCHEME: &str = "Aerie-Enrol";
const MACHINE_SCHEME: &str = "Aerie";

/// The longest backoff between connection attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// How long a connect attempt may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// The machine identifier and the secret after enrolment.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// The machine identifier.
    pub machine_id: MachineId,
    /// The 32-byte secret, in lowercase hex.
    pub secret: String,
    /// The hub URL that the identity was issued for.
    pub hub_url: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("machine_id", &self.machine_id)
            .field("secret", &"[redacted]")
            .field("hub_url", &self.hub_url)
            .finish()
    }
}

impl Identity {
    /// Loads the identity and checks the file mode.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the file is absent, unreadable, or
    /// readable by another user.
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(IDENTITY_FILE);
        check_private(&path)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AerieError::Config(format!("read the identity: {e}")))?;
        serde_json::from_str(&text)
            .map_err(|e| AerieError::Config(format!("parse the identity: {e}")))
    }

    /// Writes the identity with mode `0600`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the file cannot be written.
    pub fn save(&self, data_dir: &Path) -> Result<PathBuf> {
        let path = data_dir.join(IDENTITY_FILE);
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| AerieError::Config(format!("encode the identity: {e}")))?;
        std::fs::create_dir_all(data_dir)
            .map_err(|e| AerieError::Config(format!("create the data directory: {e}")))?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|e| AerieError::Config(format!("write the identity: {e}")))?;
        use std::io::Write;
        file.write_all(text.as_bytes())
            .map_err(|e| AerieError::Config(format!("write the identity: {e}")))?;
        file.sync_all()
            .map_err(|e| AerieError::Config(format!("sync the identity: {e}")))?;
        Ok(path)
    }
}

/// Returns the attempt identifier, creating it on first use.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the file cannot be read or written.
pub fn enrolment_attempt(data_dir: &Path) -> Result<String> {
    let path = data_dir.join(ATTEMPT_FILE);
    if path.exists() {
        check_private(&path)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| AerieError::Config(format!("read the attempt: {e}")))?;
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(AerieError::Config("the attempt file is empty".to_owned()));
        }
        return Ok(text);
    }
    use rand::RngCore as _;
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let attempt = aerie_core::hash::hex_encode(&bytes);
    std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Config(format!("create the data directory: {e}")))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| AerieError::Config(format!("write the attempt: {e}")))?;
    use std::io::Write as _;
    file.write_all(attempt.as_bytes())
        .map_err(|e| AerieError::Config(format!("write the attempt: {e}")))?;
    Ok(attempt)
}

fn check_private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| AerieError::Config(format!("stat the identity: {e}")))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Config(format!(
                "the identity file mode is {mode:o}; it must be 0600"
            )));
        }
    }
    Ok(())
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn dial(hub_url: &str, credential: &str) -> Result<Socket> {
    let mut request = hub_url
        .into_client_request()
        .map_err(|e| AerieError::Config(format!("bad hub URL: {e}")))?;
    request.headers_mut().insert(
        AUTH_HEADER,
        HeaderValue::from_str(credential)
            .map_err(|_| AerieError::Config("the credential is not a valid header".to_owned()))?,
    );
    let connect = tokio_tungstenite::connect_async(request);
    let (socket, _) = tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| AerieError::Config("the hub did not answer".to_owned()))?
        .map_err(|e| AerieError::Config(format!("connect: {e}")))?;
    Ok(socket)
}

fn hello(config: &AgentConfig) -> Envelope {
    Envelope::new(Payload::Hello(Hello {
        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
        machine_id: config
            .machine_id
            .as_deref()
            .and_then(|text| MachineId::parse(text).ok()),
        hostname: hostname(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        capabilities: CapabilitySet::baseline().names(),
    }))
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_owned())
}

fn text(envelope: &Envelope) -> Result<Message> {
    let bytes = envelope.to_bytes()?;
    Ok(Message::Text(
        String::from_utf8_lossy(&bytes).into_owned().into(),
    ))
}

async fn next_text(socket: &mut Socket) -> Result<String> {
    loop {
        let Some(frame) = socket.next().await else {
            return Err(AerieError::Protocol(
                "the hub closed the connection".to_owned(),
            ));
        };
        let frame = frame.map_err(|e| AerieError::Protocol(format!("read frame: {e}")))?;
        match frame {
            Message::Text(text) => return Ok(text.to_string()),
            Message::Close(_) => {
                return Err(AerieError::Protocol(
                    "the hub closed the connection".to_owned(),
                ));
            }
            _ => {}
        }
    }
}

async fn next_envelope(socket: &mut Socket) -> Result<Envelope> {
    loop {
        let Some(frame) = socket.next().await else {
            return Err(AerieError::Protocol(
                "the hub closed the connection".to_owned(),
            ));
        };
        let frame = frame.map_err(|e| AerieError::Protocol(format!("read frame: {e}")))?;
        match frame {
            Message::Text(text) => return Envelope::from_bytes(text.as_bytes()),
            Message::Close(_) => {
                return Err(AerieError::Protocol(
                    "the hub closed the connection".to_owned(),
                ));
            }
            _ => {}
        }
    }
}

/// Enrols this machine with a one-time token.
///
/// The receipt holds the secret, so it is written to the identity file at once
/// and never logged.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the hub refuses the token, and
/// [`AerieError::Config`] when the identity cannot be written.
pub async fn enrol(
    config: &AgentConfig,
    hub_url: &str,
    token: &str,
    data_dir: &Path,
) -> Result<Identity> {
    let attempt = enrolment_attempt(data_dir)?;
    let mut socket = dial(hub_url, &format!("{ENROL_SCHEME} {token}:{attempt}")).await?;
    socket
        .send(text(&hello(config))?)
        .await
        .map_err(|e| AerieError::Protocol(format!("send hello: {e}")))?;

    // The first frame is either a rejection or the one-time receipt. A rejection
    // arrives as an envelope, so try that first and fall back to the receipt.
    let first = next_text(&mut socket).await?;
    let receipt = match Envelope::from_bytes(first.as_bytes()) {
        Ok(envelope) => {
            if let Payload::Rejected(refused) = envelope.message {
                return Err(refusal(&refused));
            }
            return Err(AerieError::Protocol(
                "the hub sent an unexpected first frame".to_owned(),
            ));
        }
        Err(_) => EnrolmentReceipt::from_frame(&first)?,
    };
    let _ = next_envelope(&mut socket).await?;

    let identity = Identity {
        machine_id: receipt.machine_id,
        secret: receipt.secret,
        hub_url: hub_url.to_owned(),
    };
    identity.save(data_dir)?;
    tracing::info!(machine_id = %identity.machine_id, "machine enrolled");
    Ok(identity)
}

fn refusal(rejected: &Rejected) -> AerieError {
    AerieError::PolicyDenied(format!("the hub refused this agent: {}", rejected.message))
}

/// The outcome of one connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disconnect {
    /// The hub closed the session. Reconnect with the normal backoff.
    Closed,
    /// The hub refused this machine. Stop; a refusal does not get better.
    Refused,
}

/// Runs one session: hello, welcome, then heartbeat until the hub closes.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the hub refuses the machine, and a
/// protocol error when the connection breaks.
pub async fn session(config: &AgentConfig, identity: &Identity) -> Result<Disconnect> {
    let credential = format!(
        "{MACHINE_SCHEME} {}:{}",
        identity.machine_id, identity.secret
    );
    let mut socket = dial(&identity.hub_url, &credential).await?;
    socket
        .send(text(&hello(config))?)
        .await
        .map_err(|e| AerieError::Protocol(format!("send hello: {e}")))?;

    let welcome = next_envelope(&mut socket).await?;
    let Payload::Welcome(Welcome {
        heartbeat_interval_secs,
        ..
    }) = welcome.message
    else {
        if let Payload::Rejected(refused) = welcome.message {
            tracing::error!(reason = ?refused.reason, message = %refused.message, "hub refused this machine");
            return Ok(Disconnect::Refused);
        }
        return Err(AerieError::Protocol("expected welcome".to_owned()));
    };
    tracing::info!(
        machine_id = %identity.machine_id,
        heartbeat_interval_secs,
        "session open"
    );

    let interval = Duration::from_secs(u64::from(heartbeat_interval_secs.max(1)));
    let mut ticker = tokio::time::interval(interval);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let beat = Envelope::new(Payload::Heartbeat(Heartbeat {
                    sent_at: aerie_core::now_unix(),
                    integrity_hash: String::new(),
                    load1: 0.0,
                }));
                socket
                    .send(text(&beat)?)
                    .await
                    .map_err(|e| AerieError::Protocol(format!("send heartbeat: {e}")))?;
            }
            frame = socket.next() => {
                match frame {
                    None | Some(Ok(Message::Close(_))) => return Ok(Disconnect::Closed),
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        return Err(AerieError::Protocol(format!("read frame: {error}")));
                    }
                }
            }
        }
    }
}

/// Connects, and reconnects forever with exponential backoff and jitter.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] only when the hub refuses the machine,
/// because a refusal is permanent. Every other failure is retried.
pub async fn connect_forever(config: &AgentConfig, identity: &Identity) -> Result<()> {
    use rand::Rng as _;
    let mut backoff = Duration::from_millis(500);
    loop {
        match session(config, identity).await {
            Ok(Disconnect::Refused) => {
                return Err(AerieError::PolicyDenied(
                    "the hub refused this machine; re-enrol it".to_owned(),
                ));
            }
            Ok(Disconnect::Closed) => {
                tracing::info!("session closed by the hub; reconnecting");
                backoff = Duration::from_millis(500);
            }
            Err(error) => {
                tracing::warn!(error = %error, "session failed; retrying");
            }
        }
        let jitter = rand::rngs::OsRng.gen_range(0..=backoff.as_millis() as u64 / 4);
        let wait = backoff + Duration::from_millis(jitter);
        tokio::time::sleep(wait).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debug_form_hides_the_secret() {
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "ab".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
        };
        let text = format!("{identity:?}");
        assert!(text.contains("[redacted]"));
        assert!(!text.contains("abab"));
    }

    #[test]
    fn the_attempt_is_stable_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let first = enrolment_attempt(dir.path()).unwrap();
        let second = enrolment_attempt(dir.path()).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join(ATTEMPT_FILE);
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn an_identity_round_trips_with_a_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "cd".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
        };
        let path = identity.save(dir.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(Identity::load(dir.path()).unwrap(), identity);
    }

    #[test]
    fn a_world_readable_identity_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "ef".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
        };
        let path = identity.save(dir.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(Identity::load(dir.path()).is_err());
        }
        let _ = path;
    }
}
