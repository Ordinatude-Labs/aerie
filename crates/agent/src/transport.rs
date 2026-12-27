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
use std::sync::Arc;
use std::time::Duration;

use aerie_core::hash::{hex_decode, hex_encode};
use aerie_core::{AerieError, MachineId, RequestId, Result};
use aerie_policy::{CapabilitySet, NetworkPolicy};
use aerie_protocol::Envelope;
use aerie_protocol::enrolment::EnrolmentReceipt;
use aerie_protocol::messages::{
    CertIssued, CertRenew, ContainerCheck, ContainerResult, ContainerStart, ContainerStop,
    DesktopClipboard, DesktopClosed, DesktopFrame, DesktopInput, DesktopOpen, DesktopOpened,
    FileRead, FileResult, FileWrite, Heartbeat, Hello, JobExit, JobOutput, JobStart, JobStarted,
    Payload, PtyClose, PtyError, PtyInput, PtyOpen, PtyResize, Rejected, Welcome,
};
use futures_util::{FutureExt as _, SinkExt, StreamExt};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::Connector;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::config::AgentConfig;
use crate::rfb;
use crate::runner::{self, JobSpec, RunnerEvent};

// The terminal is a Unix feature. The module lives beside the transport so the
// transport owns every frame that it opens. Another platform answers a
// `pty.open` with a clear refusal.
#[cfg(unix)]
#[path = "pty.rs"]
pub(crate) mod pty;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type ReadHalf = futures_util::stream::SplitStream<Socket>;

/// The file that holds the machine identifier and its secret.
pub const IDENTITY_FILE: &str = "machine.json";

/// The file that holds the enrolment attempt identifier.
///
/// The value must survive a restart and every retry of the same enrolment, so it
/// lives in a file rather than in memory. It is not a secret, but the same rules
/// apply because it names one installation.
pub const ATTEMPT_FILE: &str = "enrolment-attempt";

/// The file that holds the client certificate after a renewal.
pub const CLIENT_CERT_FILE: &str = "client.crt.pem";

/// The file that holds the client private key after a renewal.
pub const CLIENT_KEY_FILE: &str = "client.key.pem";

/// The file that holds the certificate expiry when the identity has none.
pub const CLIENT_EXPIRY_FILE: &str = "client.not_after";

/// How soon before expiry the agent asks for a renewal, in seconds.
const RENEW_BEFORE: i64 = 7 * 24 * 60 * 60;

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
    /// The expiry of the current client certificate, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<i64>,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("machine_id", &self.machine_id)
            .field("secret", &"[redacted]")
            .field("hub_url", &self.hub_url)
            .field("not_after", &self.not_after)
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

/// Returns true when the certificate expires within the renewal window.
///
/// A certificate with no recorded expiry is left alone: the agent cannot prove
/// that a renewal is due, and a needless renewal replaces a usable key.
fn renewal_due(not_after: Option<i64>) -> bool {
    not_after.is_some_and(|expiry| expiry.saturating_sub(aerie_core::now_unix()) <= RENEW_BEFORE)
}

/// Writes a private file with mode `0600`.
///
/// The mode is set after the write as well, so a file that already existed with
/// wider permissions becomes private.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| AerieError::Config(format!("write {}: {e}", path.display())))?;
    use std::io::Write as _;
    file.write_all(bytes)
        .map_err(|e| AerieError::Config(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Config(format!("sync {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| AerieError::Config(format!("chmod {}: {e}", path.display())))?;
    }
    Ok(())
}

/// Returns the expiry that the data directory records, when there is one.
///
/// A renewal writes this value next to the certificate, so an installation whose
/// identity file predates the `not_after` field still renews on time.
fn recorded_expiry(data_dir: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(data_dir.join(CLIENT_EXPIRY_FILE)).ok()?;
    text.trim().parse().ok()
}

/// Writes a renewed certificate and key, and records the new expiry.
fn store_renewed_certificate(
    data_dir: &Path,
    identity: &Identity,
    issued: &CertIssued,
) -> Result<()> {
    if issued.cert_pem.trim().is_empty() || issued.key_pem.trim().is_empty() {
        return Err(AerieError::Protocol(
            "the hub sent an empty certificate or key".to_owned(),
        ));
    }
    write_private(&data_dir.join(CLIENT_CERT_FILE), issued.cert_pem.as_bytes())?;
    write_private(&data_dir.join(CLIENT_KEY_FILE), issued.key_pem.as_bytes())?;
    write_private(
        &data_dir.join(CLIENT_EXPIRY_FILE),
        issued.not_after.to_string().as_bytes(),
    )?;
    let mut updated = identity.clone();
    updated.not_after = Some(issued.not_after);
    updated.save(data_dir)?;
    tracing::info!(not_after = issued.not_after, "client certificate renewed");
    Ok(())
}

/// The TLS setup for one hub connection.
enum HubTls {
    /// The public roots that the TLS stack bundles.
    PublicRoots,
    /// A root store that holds only the hub CA certificates.
    PrivateCa(Arc<ClientConfig>),
}

/// Loads the hub CA file and builds a client config that trusts only it.
///
/// Returns the config and the number of certificates in its root store.
/// The file must hold at least one certificate.
fn private_ca_config(path: &Path) -> Result<(Arc<ClientConfig>, usize)> {
    let pem = std::fs::read(path)
        .map_err(|e| AerieError::Config(format!("read the hub CA {}: {e}", path.display())))?;
    let mut roots = RootCertStore::empty();
    let mut count = 0;
    for cert in CertificateDer::pem_slice_iter(&pem) {
        let cert = cert
            .map_err(|e| AerieError::Config(format!("parse the hub CA {}: {e}", path.display())))?;
        roots
            .add(cert)
            .map_err(|e| AerieError::Config(format!("parse the hub CA {}: {e}", path.display())))?;
        count += 1;
    }
    if count == 0 {
        return Err(AerieError::Config(format!(
            "the hub CA file {} holds no certificate",
            path.display()
        )));
    }
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok((Arc::new(config), count))
}

/// Chooses the root source for the hub connection.
///
/// A `wss://` URL with `hub_ca` set must never fall back to the public roots.
/// This function has no fallback: a private CA either builds a config or
/// returns an error, and a missing CA selects [`HubTls::PublicRoots`] directly.
fn hub_tls(hub_ca: Option<&Path>) -> Result<HubTls> {
    match hub_ca {
        None => Ok(HubTls::PublicRoots),
        Some(path) => Ok(HubTls::PrivateCa(private_ca_config(path)?.0)),
    }
}

/// This binary's hash, computed once for the process, in the background.
///
/// The hash covers the whole executable, so it is the same for every session: a
/// process that hashed itself once has nothing to learn from hashing again.
/// Reading a large debug build from a cold page cache took eighteen seconds on
/// this machine, and doing that read *after* the welcome is what broke the
/// session: the hub counts frames, the agent sent none while it read, and a
/// session that goes quiet for longer than the heartbeat window is closed as dead
/// (plan §7.49.88).
///
/// So the read starts before the socket is opened and runs on a blocking thread,
/// and a session never waits for it. A heartbeat sent before the read finishes
/// carries an empty hash, which the hub accepts and simply does not record.
/// This binary's hash, once the background read has finished.
static HASH: std::sync::OnceLock<std::sync::Arc<str>> = std::sync::OnceLock::new();

fn start_integrity_hash() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        tokio::task::spawn_blocking(|| {
            let hash = match crate::integrity::self_hash() {
                Ok(hash) => hash,
                Err(error) => {
                    tracing::warn!(error = %error, "cannot hash the agent binary");
                    String::new()
                }
            };
            let _ = HASH.set(std::sync::Arc::from(hash));
            tracing::info!("the agent binary was hashed");
        });
    });
}

/// Returns the hash if the background read has finished, and `""` if not.
fn integrity_hash() -> &'static str {
    start_integrity_hash();
    HASH.get().map_or("", |hash| hash.as_ref())
}

async fn dial(hub_url: &str, credential: &str, hub_ca: Option<&Path>) -> Result<Socket> {
    // Hashing the executable takes as long as reading it takes. It starts here,
    // before the socket, so a slow disk costs nothing that the hub can see.
    start_integrity_hash();
    let mut request = hub_url
        .into_client_request()
        .map_err(|e| AerieError::Config(format!("bad hub URL: {e}")))?;
    request.headers_mut().insert(
        AUTH_HEADER,
        HeaderValue::from_str(credential)
            .map_err(|_| AerieError::Config("the credential is not a valid header".to_owned()))?,
    );
    // A `wss://` URL with `hub_ca` set must never fall back to the public
    // roots. The connector is selected before the connect call, and the
    // public-root branch exists only when `hub_ca` is absent.
    let connect = match hub_tls(hub_ca)? {
        HubTls::PublicRoots => tokio_tungstenite::connect_async(request).boxed(),
        HubTls::PrivateCa(config) => tokio_tungstenite::connect_async_tls_with_config(
            request,
            None,
            false,
            Some(Connector::Rustls(config)),
        )
        .boxed(),
    };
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
        // The capabilities that this agent enforces without the hub. The hub
        // may add to the set in its welcome, from the grants that the owner
        // recorded for this machine, and it ignores this field. The claim is
        // therefore the floor and not the whole set.
        capabilities: CapabilitySet::baseline().names(),
    }))
}

fn hostname() -> String {
    // The kernel, not the environment: `HOSTNAME` is absent in a service.
    aerie_core::host::host_name_or_unknown()
}

/// Returns the capabilities that the hub sent in its welcome frame.
///
/// The set never holds a capability that the hub did not send. An unknown name
/// is not granted, and an empty list gives an empty set.
pub(crate) fn capabilities_from_welcome(names: &[String]) -> CapabilitySet {
    let mut set = CapabilitySet::empty();
    for name in names {
        match aerie_policy::Capability::from_name(name) {
            Ok(capability) => set.insert(capability),
            Err(error) => {
                tracing::warn!(capability = %name, error = %error, "the hub sent an unknown capability");
            }
        }
    }
    set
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

async fn next_envelope(socket: &mut ReadHalf) -> Result<Envelope> {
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
    let mut socket = dial(
        hub_url,
        &format!("{ENROL_SCHEME} {token}:{attempt}"),
        config.hub_ca.as_deref(),
    )
    .await?;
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
    let mut incoming = socket.split().1;
    let _ = next_envelope(&mut incoming).await?;

    let identity = Identity {
        machine_id: receipt.machine_id,
        secret: receipt.secret,
        hub_url: hub_url.to_owned(),
        not_after: None,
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

/// Maps a store stream to the protocol stream.
const fn wire_stream(stream: aerie_store::jobs::Stream) -> aerie_protocol::messages::Stream {
    match stream {
        aerie_store::jobs::Stream::Stdout => aerie_protocol::messages::Stream::Stdout,
        aerie_store::jobs::Stream::Stderr => aerie_protocol::messages::Stream::Stderr,
    }
}

/// The state that a remote job needs.
struct RemoteJob {
    config: AgentConfig,
    /// The machine this session enrolled as.
    ///
    /// The identity is on disk, not in the config, so a job that took its
    /// machine identifier from the config got an empty string and no approval
    /// could ever verify.
    machine_id: String,
    store: aerie_store::Store,
    data_dir: std::path::PathBuf,
    bundle: aerie_policy::PolicyBundle,
    capabilities: CapabilitySet,
    /// The values the owner allowed: what each was declared for, the value, and the lease it
    /// was delivered under. Empty for a job that needed no secret.
    secrets: Vec<(aerie_protocol::messages::JobSecret, String, String)>,
    start: JobStart,
    sink: tokio::sync::mpsc::UnboundedSender<String>,
    cancel: tokio::sync::watch::Receiver<Option<Cancel>>,
    running: RunningJobs,
}

/// The jobs that are waiting for a secret, keyed by job identifier.
type Awaiting = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, HeldJob>>>;

/// How long a job waits for the owner before it is refused.
///
/// An owner who is asleep is not an owner who said no, and a job that waits forever holds a
/// machine. Two minutes is long enough to read a prompt and short enough that the queue behind
/// the job is not stopped by it.
const SECRET_WAIT: Duration = Duration::from_secs(120);

/// One job that the agent is holding until the owner answers.
#[derive(Clone, Debug)]
struct HeldJob {
    /// The frame that was received and not yet acted on.
    start: aerie_protocol::messages::JobStart,
    /// One entry per declared secret, in the order the frame declared them.
    items: Vec<HeldItem>,
}

/// One secret of a held job.
#[derive(Clone, Debug)]
struct HeldItem {
    /// What the job asked for.
    declared: aerie_protocol::messages::JobSecret,
    /// The request identifier, so an answer can be matched before a lease exists.
    reply_to: RequestId,
    /// The lease, once the hub has created one.
    lease_id: Option<String>,
    /// The value, once the owner allowed it.
    value: Option<String>,
    /// Why it was refused, when it was.
    refusal: Option<String>,
}

impl HeldItem {
    /// Returns true when this item has an answer.
    fn answered(&self) -> bool {
        self.value.is_some() || self.refusal.is_some()
    }
}

/// Everything a held job needs to start once its secrets are answered.
struct HoldRequest {
    awaiting: Awaiting,
    outgoing: tokio::sync::mpsc::UnboundedSender<String>,
    running: RunningJobs,
    config: AgentConfig,
    machine_id: String,
    store: aerie_store::Store,
    data_dir: PathBuf,
    bundle: aerie_policy::PolicyBundle,
    capabilities: CapabilitySet,
    start: aerie_protocol::messages::JobStart,
}

/// Holds one job and asks the hub for each secret it declared.
///
/// The job is not started here. It starts when the last answer arrives, or it fails with the
/// reason the owner gave. A timer is started with it, so an owner who never answers does not
/// hold the machine.
fn hold_for_secrets(request: HoldRequest) -> Result<()> {
    let job_id = request.start.job_id.to_string();
    let mut items = Vec::with_capacity(request.start.secrets.len());
    for declared in &request.start.secrets {
        let reply_to = RequestId::new();
        let frame = Envelope {
            protocol: aerie_protocol::PROTOCOL_VERSION,
            request_id: reply_to,
            message: Payload::SecretRequest(aerie_protocol::messages::SecretRequest {
                reply_to,
                job_id: request.start.job_id,
                subtask_id: request
                    .start
                    .subtask
                    .as_ref()
                    .map(|subtask| subtask.id.clone()),
                reference: declared.reference.clone(),
                scope: declared.scope.clone(),
                field: declared.field.clone(),
                purpose: declared.purpose.clone(),
            }),
        };
        let _ = request
            .outgoing
            .send(String::from_utf8_lossy(&frame.to_bytes()?).into_owned());
        items.push(HeldItem {
            declared: declared.clone(),
            reply_to,
            lease_id: None,
            value: None,
            refusal: None,
        });
    }
    request
        .awaiting
        .lock()
        .map_err(|_| AerieError::Internal("the held job map".to_owned()))?
        .insert(
            job_id.clone(),
            HeldJob {
                start: request.start.clone(),
                items,
            },
        );
    tracing::info!(job_id = %job_id, "job held until the owner answers for its secrets");

    // The timer is a copy of everything the job needs, so the job is not lost if the session
    // drops the frame that started it.
    let timeout = HoldRequest {
        awaiting: request.awaiting,
        outgoing: request.outgoing,
        running: request.running,
        config: request.config,
        machine_id: request.machine_id,
        store: request.store,
        data_dir: request.data_dir,
        bundle: request.bundle,
        capabilities: request.capabilities,
        start: request.start,
    };
    tokio::spawn(async move {
        tokio::time::sleep(SECRET_WAIT).await;
        let still_held = timeout
            .awaiting
            .lock()
            .map(|mut held| held.remove(&job_id))
            .ok()
            .flatten();
        if still_held.is_some() {
            tracing::warn!(job_id = %job_id, "the owner did not answer in time");
            fail_held_job(
                &timeout.outgoing,
                &timeout.running,
                &timeout.start,
                "no answer for the secret this job needs within two minutes",
            );
        }
    });
    Ok(())
}

/// Applies one answer and returns the frame of the job when every secret has one.
fn on_secret_answer(
    awaiting: &Awaiting,
    answer: &aerie_protocol::messages::SecretAnswer,
) -> Result<Option<HeldJob>> {
    let mut held = awaiting
        .lock()
        .map_err(|_| AerieError::Internal("the held job map".to_owned()))?;
    let mut settled: Option<String> = None;
    for (job_id, job) in held.iter_mut() {
        let mut touched = false;
        for item in &mut job.items {
            if !answer_matches(item, answer) {
                continue;
            }
            apply_answer(item, answer);
            touched = true;
        }
        if touched && job.items.iter().all(HeldItem::answered) {
            settled = Some(job_id.clone());
        }
    }
    Ok(settled.and_then(|job_id| held.remove(&job_id)))
}

/// Returns true when the answer names the held item, directly or through its lease.
fn answer_matches(item: &HeldItem, answer: &aerie_protocol::messages::SecretAnswer) -> bool {
    item.reply_to == answer.reply_to
        || item
            .lease_id
            .as_deref()
            .is_some_and(|lease| lease == answer.lease_id)
}

/// Stores one answer in the held item it names.
fn apply_answer(item: &mut HeldItem, answer: &aerie_protocol::messages::SecretAnswer) {
    match answer.state.as_str() {
        "pending" => {
            if item.lease_id.is_none() {
                item.lease_id = Some(answer.lease_id.clone());
            }
        }
        "granted" => match &answer.value {
            Some(value) => item.value = Some(value.clone()),
            None => {
                item.refusal = Some("the owner allowed the secret and no value arrived".to_owned());
            }
        },
        other => {
            item.refusal = Some(format!(
                "the secret was {other}{}",
                answer
                    .reason
                    .as_deref()
                    .map(|reason| format!(": {reason}"))
                    .unwrap_or_default()
            ));
        }
    }
}

/// Starts a job whose secrets are answered, or reports why it cannot start.
///
/// A refusal is the job's failure and not the session's: the owner said no, or did not answer,
/// and the person reading the job's output needs that sentence in it.
fn start_held_job(request: HoldRequest, items: Vec<HeldItem>) {
    let refused: Vec<String> = items
        .iter()
        .filter_map(|item| {
            item.refusal.as_ref().map(|reason| {
                format!(
                    "the secret for {} was refused: {reason}",
                    if item.declared.reference.is_empty() {
                        item.declared.field.clone()
                    } else {
                        item.declared.reference.clone()
                    }
                )
            })
        })
        .collect();
    if !refused.is_empty() {
        tracing::warn!(job_id = %request.start.job_id, "a held job was refused");
        fail_held_job(
            &request.outgoing,
            &request.running,
            &request.start,
            &refused.join("; "),
        );
        return;
    }
    let secrets: Vec<(aerie_protocol::messages::JobSecret, String, String)> = items
        .into_iter()
        .filter_map(|item| {
            item.value
                .map(|value| (item.declared, value, item.lease_id.unwrap_or_default()))
        })
        .collect();
    let receiver = request.running.start(&request.start.job_id.to_string());
    tokio::spawn(async move {
        run_remote_job(RemoteJob {
            config: request.config,
            machine_id: request.machine_id,
            store: request.store,
            data_dir: request.data_dir,
            bundle: request.bundle,
            capabilities: request.capabilities,
            secrets,
            start: request.start,
            sink: request.outgoing,
            cancel: receiver,
            running: request.running,
        })
        .await;
    });
}

/// Reports a held job that cannot start and marks it finished.
fn fail_held_job(
    outgoing: &tokio::sync::mpsc::UnboundedSender<String>,
    running: &RunningJobs,
    start: &aerie_protocol::messages::JobStart,
    reason: &str,
) {
    let exit = JobExit {
        job_id: start.job_id,
        exit_code: None,
        signal: None,
        duration_ms: 0,
        truncated: false,
        reason: Some(reason.to_owned()),
    };
    if let Ok(bytes) = Envelope::new(Payload::JobExit(exit)).to_bytes() {
        let _ = outgoing.send(String::from_utf8_lossy(&bytes).into_owned());
    }
    running.finished(&start.job_id.to_string());
}

/// Runs one job and reports it to the hub as it goes.
async fn run_remote_job(job: RemoteJob) {
    let RemoteJob {
        config,
        machine_id,
        store,
        data_dir,
        bundle,
        capabilities,
        secrets,
        start,
        sink,
        cancel,
        running,
    } = job;
    let job_id = start.job_id.to_string();
    // The local kill switch outranks the hub. It is checked here, before the
    // process starts, and every half second while the job runs, because the
    // operator who engaged it is not in this process.
    if crate::switch::engaged(&data_dir) {
        tracing::warn!(job_id = %job_id, "the local kill switch refused a job");
        refuse_job(
            &sink,
            &running,
            &job_id,
            "the local kill switch is engaged on this machine; run `aerie-agent resume`                  on it to take jobs again"
                .to_owned(),
        );
        return;
    }
    // A job may only run inside the allowed roots. The check happens here, before
    // the process starts, and it fails closed when the config sets no root.
    if let Err(error) = crate::guard::check_cwd(&start.cwd, &config.allowed_roots) {
        tracing::warn!(job_id = %job_id, error = %error, "the allowed roots refused a job");
        refuse_job(&sink, &running, &job_id, error.to_string());
        return;
    }
    // The value is about to reach the child, so the lease is spent here and the hub is told.
    // A hub that never hears it keeps the lease and refuses to deliver it again, which is the
    // safe direction: the value exists once, in this process, for this job.
    spend_secrets(&store, &machine_id, &sink, &job_id, &secrets).await;
    let secret_values: Vec<(aerie_protocol::messages::JobSecret, String)> = secrets
        .iter()
        .map(|(declared, value, _lease)| (declared.clone(), value.clone()))
        .collect();
    let timeout = Duration::from_secs(u64::from(start.timeout_secs.max(1)));
    let spill_root = data_dir.join("job-output");
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    let events_ref = events.clone();
    let forward = spawn_event_forwarder(received, &sink, job_id.clone());

    // A job that is already running must stop when the switch goes in.
    let watcher = spawn_switch_watcher(data_dir.clone(), job_id.clone(), running.clone());

    let outcome = runner::run(
        &config,
        &bundle,
        &capabilities,
        &store,
        &JobSpec {
            machine_id: &machine_id,
            cwd: Some(&start.cwd),
            spill_root: &spill_root,
            data_dir: &spill_root,
            argv: &start.argv,
            timeout,
            egress: config.egress,
            // The wire form is already the policy crate type, decoded from the
            // `none`, `hub`, or `allowlist` string.
            network_policy: start.network_policy,
            // A configured list reaches the wrapper only for an `allowlist`
            // job. An empty list stays `None`, so `wrap_policy` refuses the
            // job (fail closed) rather than run it with no rules.
            allowlist: match start.network_policy {
                NetworkPolicy::Allowlist if !config.network_allowlist.is_empty() => {
                    Some(&config.network_allowlist)
                }
                _ => None,
            },
            job_id: Some(&job_id),
            grant: start.grant.as_ref(),
            // The hub asks for a container; the runner checks it against this
            // agent's allowlist and refuses an image the operator has not named.
            container: start
                .container
                .as_ref()
                .map(|request| request.image.as_deref().unwrap_or("")),
            secrets: &secret_values,
            sink: Some(&events_ref),
            cancel: Some(&cancel),
        },
    )
    .await;
    watcher.abort();
    drop(events_ref);
    drop(events);
    let _ = forward.await;

    let exit = job_exit(&job_id, outcome);
    if let Ok(bytes) = Envelope::new(Payload::JobExit(exit)).to_bytes() {
        let _ = sink.send(String::from_utf8_lossy(&bytes).into_owned());
    }
    running.finished(&job_id);
}

/// Reports a job that never started and marks it finished.
fn refuse_job(
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    running: &RunningJobs,
    job_id: &str,
    reason: String,
) {
    let exit = JobExit {
        job_id: aerie_core::JobId::parse(job_id).unwrap_or_else(|_| aerie_core::JobId::new()),
        exit_code: None,
        signal: None,
        duration_ms: 0,
        truncated: false,
        reason: Some(reason),
    };
    if let Ok(bytes) = Envelope::new(Payload::JobExit(exit)).to_bytes() {
        let _ = sink.send(String::from_utf8_lossy(&bytes).into_owned());
    }
    running.finished(job_id);
}

/// Tells the hub that each secret's lease is spent and writes its audit row.
///
/// A hub that never hears it keeps the lease and refuses to deliver it again, which is the
/// safe direction: the value exists once, in this process, for this job.
async fn spend_secrets(
    store: &aerie_store::Store,
    machine_id: &str,
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    job_id: &str,
    secrets: &[(aerie_protocol::messages::JobSecret, String, String)],
) {
    for (declared, value, lease) in secrets {
        if !lease.is_empty() {
            let used = Envelope::new(Payload::SecretUsed(aerie_protocol::messages::SecretUsed {
                lease_id: lease.clone(),
            }));
            if let Ok(bytes) = used.to_bytes() {
                let _ = sink.send(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        if let Err(error) = aerie_store::append_audit(
            store.pool(),
            None,
            Some(machine_id),
            "secret.injected",
            &serde_json::json!({
                "job_id": job_id,
                "reference": declared.reference,
                "scope": declared.scope,
                "bytes": value.len(),
            }),
        )
        .await
        {
            tracing::warn!(%error, "the injection was not audited");
        }
    }
}

/// Forwards the runner's events to the hub until the channel closes.
fn spawn_event_forwarder(
    mut received: tokio::sync::mpsc::UnboundedReceiver<RunnerEvent>,
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    job_id: String,
) -> tokio::task::JoinHandle<()> {
    let sink = sink.clone();
    tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            let envelope = match event {
                RunnerEvent::Started { pid } => Envelope::new(Payload::JobStarted(JobStarted {
                    job_id: aerie_core::JobId::parse(&job_id)
                        .unwrap_or_else(|_| aerie_core::JobId::new()),
                    pid,
                    started_at: aerie_core::now_unix(),
                })),
                RunnerEvent::Chunk {
                    seq,
                    stream,
                    data,
                    redacted,
                } => Envelope::new(Payload::JobOutput(JobOutput {
                    job_id: aerie_core::JobId::parse(&job_id)
                        .unwrap_or_else(|_| aerie_core::JobId::new()),
                    seq,
                    stream: wire_stream(stream),
                    data_hex: aerie_core::hash::hex_encode(&data),
                    redacted,
                })),
            };
            if let Ok(bytes) = envelope.to_bytes() {
                let _ = sink.send(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
    })
}

/// Stops a running job when the operator engages the local kill switch.
fn spawn_switch_watcher(
    data_dir: std::path::PathBuf,
    job_id: String,
    running: RunningJobs,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            if crate::switch::engaged(&data_dir) {
                if running.cancel(&job_id, Cancel::Owner) {
                    tracing::warn!(job_id = %job_id, "the local kill switch cancelled a job");
                }
                return;
            }
        }
    })
}

/// Builds the exit frame for a job that ran.
fn job_exit(job_id: &str, outcome: Result<runner::RunOutcome>) -> JobExit {
    match outcome {
        Ok(outcome) => JobExit {
            job_id: aerie_core::JobId::parse(job_id).unwrap_or_else(|_| aerie_core::JobId::new()),
            exit_code: outcome.exit_code,
            signal: outcome.signal,
            duration_ms: outcome.duration_ms,
            truncated: false,
            reason: None,
        },
        Err(error) => {
            // A refusal and a crash both arrive here without an exit code. The
            // reason is what tells them apart at the hub.
            tracing::warn!(job_id = %job_id, error = %error, "job refused or failed");
            JobExit {
                job_id: aerie_core::JobId::parse(job_id)
                    .unwrap_or_else(|_| aerie_core::JobId::new()),
                exit_code: None,
                signal: None,
                duration_ms: 0,
                truncated: false,
                reason: Some(error.to_string()),
            }
        }
    }
}

/// Why the hub asked to stop a job.
///
/// The set is closed. The runner freezes the process group only for
/// [`Cancel::Unclassified`], because the unknown-failure lane keeps the process
/// state as evidence. The other two codes kill the group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cancel {
    /// The owner asked to stop the job.
    Owner,
    /// A fleet stop asked to stop the job.
    Fleet,
    /// The unknown-failure lane stopped the job.
    Unclassified,
}

impl Cancel {
    /// Returns the code that the wire carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Fleet => "fleet",
            Self::Unclassified => "unclassified",
        }
    }

    /// Returns the cancel for a wire code.
    ///
    /// An unknown code maps to [`Cancel::Owner`]. A code that this build does
    /// not know must never freeze or hold a machine, and an owner cancel only
    /// kills the group.
    #[must_use]
    pub fn from_code(code: &str) -> Self {
        match code {
            "fleet" => Self::Fleet,
            "unclassified" => Self::Unclassified,
            _ => Self::Owner,
        }
    }
}

/// The jobs that a session is running, so a cancel can reach one.
#[derive(Clone, Debug, Default)]
pub struct RunningJobs(
    std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, tokio::sync::watch::Sender<Option<Cancel>>>,
        >,
    >,
);

impl RunningJobs {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a job and returns the receiver that the runner watches.
    fn start(&self, job_id: &str) -> tokio::sync::watch::Receiver<Option<Cancel>> {
        let (sender, receiver) = tokio::sync::watch::channel(None);
        if let Ok(mut jobs) = self.0.lock() {
            jobs.insert(job_id.to_owned(), sender);
        }
        receiver
    }

    /// Removes a job.
    fn finished(&self, job_id: &str) {
        if let Ok(mut jobs) = self.0.lock() {
            jobs.remove(job_id);
        }
    }

    /// Asks one job to stop, and says why.
    ///
    /// Returns false when the job is not running, so the caller can tell a
    /// cancel that landed from one that found nothing.
    pub fn cancel(&self, job_id: &str, cancel: Cancel) -> bool {
        let Ok(jobs) = self.0.lock() else {
            return false;
        };
        let Some(sender) = jobs.get(job_id) else {
            return false;
        };
        sender.send(Some(cancel)).is_ok()
    }

    /// Returns the number of running jobs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.lock().map(|jobs| jobs.len()).unwrap_or(0)
    }
}

/// The largest file that the agent will send or accept in one message.
const MAX_FILE_BYTES: usize = 1024 * 1024;

/// Builds a refusal result.
fn refused_file(request: RequestId, path: String, error: &str) -> Payload {
    Payload::FileResult(FileResult {
        request,
        path,
        data_hex: String::new(),
        error: Some(error.to_owned()),
    })
}

/// Appends one audit row for a file operation.
///
/// The detail holds the path and the byte count, never the contents.
async fn audit_file(
    store: &aerie_store::Store,
    machine_id: &str,
    action: &str,
    path: &str,
    bytes: usize,
) -> Result<()> {
    aerie_store::append_audit(
        store.pool(),
        None,
        Some(machine_id),
        action,
        &serde_json::json!({"path": path, "bytes": bytes}),
    )
    .await
    .map(|_| ())
}

/// Answers one file read for the machine that owns the session.
///
/// The guard runs first, so a path outside the roots has no row and no bytes.
async fn answer_read(
    config: &AgentConfig,
    store: &aerie_store::Store,
    machine_id: &str,
    read: FileRead,
) -> Payload {
    let FileRead { request, path } = read;
    if let Err(error) = crate::guard::check_path(&path, &config.allowed_roots) {
        return refused_file(request, path, &error.to_string());
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let error = AerieError::Storage(format!("read the file {path}: {error}"));
            return refused_file(request, path, &error.to_string());
        }
    };
    if bytes.len() > MAX_FILE_BYTES {
        let error = AerieError::Config(format!(
            "the file {path} is {} bytes; the limit is {MAX_FILE_BYTES}",
            bytes.len()
        ));
        return refused_file(request, path, &error.to_string());
    }
    if let Err(error) = audit_file(store, machine_id, "file.read", &path, bytes.len()).await {
        return refused_file(request, path, &error.to_string());
    }
    Payload::FileResult(FileResult {
        request,
        path,
        data_hex: hex_encode(&bytes),
        error: None,
    })
}

/// Answers one file write for the machine that owns the session.
///
/// The guard runs first. The audit row is written before the file, so a row
/// that cannot be written refuses the write (fail closed).
async fn answer_write(
    config: &AgentConfig,
    store: &aerie_store::Store,
    machine_id: &str,
    write: FileWrite,
) -> Payload {
    let FileWrite {
        request,
        path,
        data_hex,
    } = write;
    if let Err(error) = crate::guard::check_path(&path, &config.allowed_roots) {
        return refused_file(request, path, &error.to_string());
    }
    let bytes = match hex_decode(&data_hex) {
        Ok(bytes) => bytes,
        Err(error) => {
            let error = AerieError::Invalid(format!("the contents are not hex: {error}"));
            return refused_file(request, path, &error.to_string());
        }
    };
    if bytes.len() > MAX_FILE_BYTES {
        let error = AerieError::Config(format!(
            "the contents are {} bytes; the limit is {MAX_FILE_BYTES}",
            bytes.len()
        ));
        return refused_file(request, path, &error.to_string());
    }
    if let Err(error) = audit_file(store, machine_id, "file.write", &path, bytes.len()).await {
        return refused_file(request, path, &error.to_string());
    }
    if let Err(error) = crate::fsops::write_locked(Path::new(&path), &bytes, None) {
        return refused_file(request, path, &error.to_string());
    }
    Payload::FileResult(FileResult {
        request,
        path,
        data_hex: String::new(),
        error: None,
    })
}

/// Answers a request to spool a bot's computer up.
///
/// The machine decides: it owns the runtime and the image allowlist, and [`crate::container::launch`]
/// is the same function a container job goes through, so the network policy, the mount, and the
/// limits cannot drift from a job's. A refusal is a sentence and no container.
async fn answer_container_start(
    config: &AgentConfig,
    store: &aerie_store::Store,
    machine_id: &str,
    start: ContainerStart,
) -> Payload {
    let ContainerStart {
        request,
        bot,
        image,
        workspace,
        network,
    } = start;
    if let Err(error) = crate::guard::check_path(&workspace, &config.allowed_roots) {
        return refused_container(request, &error.to_string());
    }
    let started =
        crate::container::start_computer(config, &bot, image.as_deref(), &workspace, network).await;
    match started {
        Ok(identifier) => {
            audit_computer(store, machine_id, "computer.start", &bot, &identifier).await;
            Payload::ContainerResult(ContainerResult {
                request,
                container_id: identifier,
                running: true,
                error: None,
            })
        }
        Err(error) => {
            tracing::warn!(bot = %bot, %error, "the computer did not start");
            refused_container(request, error.message())
        }
    }
}

/// Answers a request to stop one bot's computer.
async fn answer_container_stop(
    config: &AgentConfig,
    store: &aerie_store::Store,
    machine_id: &str,
    stop: ContainerStop,
) -> Payload {
    let ContainerStop { request, container } = stop;
    match crate::container::stop_computer(config, &container).await {
        Ok(()) => {
            audit_computer(store, machine_id, "computer.stop", "", &container).await;
            Payload::ContainerResult(ContainerResult {
                request,
                container_id: String::new(),
                running: false,
                error: None,
            })
        }
        Err(error) => {
            tracing::warn!(container = %container, %error, "the computer did not stop");
            refused_container(request, error.message())
        }
    }
}

/// Answers whether the container of a bot's computer is still running.
async fn answer_container_check(config: &AgentConfig, check: ContainerCheck) -> Payload {
    let ContainerCheck { request, container } = check;
    match crate::container::computer_running(config, &container).await {
        Ok(running) => Payload::ContainerResult(ContainerResult {
            request,
            container_id: container,
            running,
            error: None,
        }),
        Err(error) => refused_container(request, error.message()),
    }
}

/// Records a lifecycle change on the audit chain. A failure is a warning: the answer is what the
/// caller is waiting for, and the row is a record rather than a condition of the start.
async fn audit_computer(
    store: &aerie_store::Store,
    machine_id: &str,
    action: &str,
    bot: &str,
    container: &str,
) {
    if let Err(error) = aerie_store::append_audit(
        store.pool(),
        None,
        Some(machine_id),
        action,
        &serde_json::json!({"bot": bot, "container": container}),
    )
    .await
    {
        tracing::warn!(%error, action, "the computer change was not audited");
    }
}

/// A refusal for a container request, in the shape the caller reads.
fn refused_container(request: RequestId, error: &str) -> Payload {
    Payload::ContainerResult(ContainerResult {
        request,
        container_id: String::new(),
        running: false,
        error: Some(error.to_owned()),
    })
}

/// Sends one payload as an envelope on the session.
fn send_payload(sink: &tokio::sync::mpsc::UnboundedSender<String>, payload: Payload) {
    let Ok(bytes) = Envelope::new(payload).to_bytes() else {
        return;
    };
    let _ = sink.send(String::from_utf8_lossy(&bytes).into_owned());
}

/// Sends a refusal for one terminal.
fn refuse_terminal(
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    terminal_id: String,
    message: &str,
) {
    send_payload(
        sink,
        Payload::PtyError(PtyError {
            terminal_id,
            message: message.to_owned(),
        }),
    );
}

/// The state that one terminal open needs.
#[cfg(unix)]
struct PtyOpenContext {
    config: AgentConfig,
    store: aerie_store::Store,
    bundle: aerie_policy::PolicyBundle,
    capabilities: CapabilitySet,
    machine_id: String,
    terminals: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, pty::PtyHandle>>>,
    sink: tokio::sync::mpsc::UnboundedSender<String>,
}

/// Opens one terminal and keeps its handle in the map.
///
/// The gate and the audit rows live in the terminal module. A refusal travels
/// back as `pty.error`, so the caller knows why the terminal did not open.
#[cfg(unix)]
async fn on_pty_open(context: PtyOpenContext, request: PtyOpen) {
    let PtyOpenContext {
        config,
        store,
        bundle,
        capabilities,
        machine_id,
        terminals,
        sink,
    } = context;
    let terminal_id = request.terminal_id.clone();
    let spec = pty::PtySpec {
        terminal_id: request.terminal_id,
        argv: request.argv,
        cwd: request.cwd,
        cols: request.cols,
        rows: request.rows,
        read_only: request.read_only,
        grant: request.grant,
    };
    match pty::open(
        &config,
        &bundle,
        &capabilities,
        &store,
        &machine_id,
        spec,
        sink.clone(),
    )
    .await
    {
        Ok((handle, _task)) => {
            tracing::info!(
                terminal_id = %handle.terminal_id(),
                read_only = handle.read_only(),
                "terminal opened"
            );
            // The task runs to the end of the terminal, and the handle is the
            // only way to reach it. A handle that replaces another closes the
            // older terminal, because the older command channel then closes.
            let replaced = terminals
                .lock()
                .map(|mut map| map.insert(terminal_id.clone(), handle).is_some())
                .unwrap_or(false);
            if replaced {
                tracing::warn!(terminal_id = %terminal_id, "a terminal replaced an open one");
            }
        }
        Err(error) => {
            tracing::warn!(terminal_id = %terminal_id, error = %error, "terminal refused");
            refuse_terminal(&sink, terminal_id, error.message());
        }
    }
}

/// Sends input to one terminal.
#[cfg(unix)]
fn on_terminal_input(
    terminals: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, pty::PtyHandle>>>,
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    input: PtyInput,
) {
    let handle = terminals
        .lock()
        .ok()
        .and_then(|map| map.get(&input.terminal_id).cloned());
    let Some(handle) = handle else {
        refuse_terminal(
            sink,
            input.terminal_id,
            "no terminal with this identifier is open",
        );
        return;
    };
    let data = match hex_decode(&input.data_hex) {
        Ok(data) => data,
        Err(error) => {
            refuse_terminal(
                sink,
                input.terminal_id,
                &format!("the input is not hex: {error}"),
            );
            return;
        }
    };
    if let Err(error) = handle.input(data) {
        refuse_terminal(sink, input.terminal_id, error.message());
    }
}

/// Resizes one terminal.
#[cfg(unix)]
fn on_terminal_resize(
    terminals: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, pty::PtyHandle>>>,
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    request: PtyResize,
) {
    let handle = terminals
        .lock()
        .ok()
        .and_then(|map| map.get(&request.terminal_id).cloned());
    match handle {
        Some(handle) => {
            if let Err(error) = handle.resize(request.cols, request.rows) {
                refuse_terminal(sink, request.terminal_id, error.message());
            }
        }
        None => refuse_terminal(
            sink,
            request.terminal_id,
            "no terminal with this identifier is open",
        ),
    }
}

/// Closes one terminal. The task sends `pty.closed` after the process ends.
#[cfg(unix)]
fn on_terminal_close(
    terminals: &std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, pty::PtyHandle>>>,
    sink: &tokio::sync::mpsc::UnboundedSender<String>,
    request: PtyClose,
) {
    let handle = terminals
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&request.terminal_id));
    match handle {
        Some(handle) => {
            if let Err(error) = handle.close() {
                refuse_terminal(sink, request.terminal_id, error.message());
            }
        }
        None => refuse_terminal(
            sink,
            request.terminal_id,
            "no terminal with this identifier is open",
        ),
    }
}

/// The port of the VNC server that a desktop container publishes.
const VNC_PORT_BASE: u16 = 5900;

/// How many times a started desktop is connected to before it is refused.
const DESKTOP_CONNECT_ATTEMPTS: u32 = 20;

/// How long to wait between attempts to reach a started desktop, in milliseconds.
const DESKTOP_CONNECT_DELAY_MS: u64 = 250;

/// How long one attempt to reach a started desktop may take, in milliseconds.
const DESKTOP_CONNECT_TIMEOUT_MS: u64 = 500;

/// The most bytes that one desktop frame carries.
const DESKTOP_CHUNK_BYTES: usize = 32 * 1024;

/// One command for a running desktop connection.
enum DesktopCommand {
    /// Bytes for the VNC stream.
    Write(Vec<u8>),
    /// End the connection.
    Close,
}

/// The command that stops the container behind a desktop, and the files that
/// described it.
struct DesktopStop {
    /// The runtime argument vector that removes the container.
    argv: Vec<String>,
    /// The display lock and the container identifier file.
    files: Vec<PathBuf>,
}

impl DesktopStop {
    /// Removes the container and releases the display.
    fn run(self) {
        if let Some((program, args)) = self.argv.split_first() {
            let _ = std::process::Command::new(program).args(args).output();
        }
        for file in self.files {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// A desktop that [`Desktops::open_desktop`] produced.
struct DesktopConnection {
    /// The stream to the VNC server on the machine.
    stream: tokio::net::TcpStream,
    /// How to stop the container, when this agent started one.
    stop: Option<DesktopStop>,
    /// The image the machine started.
    image: String,
    /// The display the machine claimed.
    display: String,
}

/// The handle that the session holds for one desktop.
#[derive(Clone)]
struct DesktopHandle {
    terminal_id: String,
    read_only: bool,
    /// The reader that tells a control message from an input message.
    ///
    /// Only a view-only session needs it, but it is built for every session so
    /// that the field never changes shape; a writable session never looks at it.
    framer: std::sync::Arc<std::sync::Mutex<rfb::Framer>>,
    commands: tokio::sync::mpsc::UnboundedSender<DesktopCommand>,
}

impl DesktopHandle {
    /// Returns the identifier of the surface that the machine opened.
    fn terminal_id(&self) -> &str {
        &self.terminal_id
    }

    /// Returns true when the session refuses input.
    const fn read_only(&self) -> bool {
        self.read_only
    }

    /// Writes bytes to the VNC stream.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::NotFound`] when the connection has already ended.
    fn write(&self, data: Vec<u8>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.commands
            .send(DesktopCommand::Write(data))
            .map_err(|_| {
                AerieError::NotFound(format!("the desktop {} is closed", self.terminal_id))
            })
    }

    /// Sends client bytes to the desktop, or filters them on a view-only session.
    ///
    /// This is the one security control of the desktop: a session opened
    /// without `input` must never reach the machine with a message that changes
    /// it. Refusing every byte would be simpler and would also be wrong — RFB
    /// asks the client for a pixel format, an encoding list, and an update
    /// request before the server sends anything, so a session that refuses
    /// everything shows a black rectangle for ever. The bytes are therefore cut
    /// into messages by [`rfb::Framer`], the control messages are relayed, and
    /// the input messages are not.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when an input message was refused or
    /// the stream could no longer be read, and [`AerieError::NotFound`] when the
    /// connection has already ended.
    fn input(&self, data: Vec<u8>) -> Result<()> {
        if !self.read_only {
            return self.write(data);
        }
        let (relay, broken) = {
            let mut framer = match self.framer.lock() {
                Ok(framer) => framer,
                Err(poisoned) => poisoned.into_inner(),
            };
            let relay = framer.push(&data);
            (relay, framer.is_broken())
        };
        // The control bytes that did arrive are still relayed. A stream that has
        // lost its boundaries is closed to further input, but the handshake that
        // came before the bad byte was already legitimate.
        if !relay.control.is_empty() {
            self.write(relay.control)?;
        }
        if broken {
            let message_type = relay.unknown.unwrap_or_default();
            return Err(AerieError::PolicyDenied(format!(
                "this desktop is view only, and the client sent a message that cannot be \
                 placed ({message_type}); the session is closed to further input"
            )));
        }
        if relay.refused > 0 {
            return Err(AerieError::PolicyDenied(format!(
                "this desktop is view only, so {} input message(s) were refused",
                relay.refused
            )));
        }
        Ok(())
    }

    /// Asks the connection to end.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::NotFound`] when the connection has already ended.
    fn close(&self) -> Result<()> {
        self.commands.send(DesktopCommand::Close).map_err(|_| {
            AerieError::NotFound(format!("the desktop {} is closed", self.terminal_id))
        })
    }
}

/// Starts one desktop. A test replaces it with a fake VNC listener.
type DesktopOpener =
    std::sync::Arc<dyn Fn(&DesktopOpen) -> Result<DesktopConnection> + Send + Sync>;

/// The desktop sessions of one connection.
struct Desktops {
    sessions: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, DesktopHandle>>>,
    /// Starts one desktop.
    opener: DesktopOpener,
    sink: tokio::sync::mpsc::UnboundedSender<String>,
}

impl Desktops {
    /// Builds the desktop sessions of one connection.
    fn new(
        config: &AgentConfig,
        data_dir: &Path,
        sink: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> Self {
        let config = config.clone();
        let data_dir = data_dir.to_path_buf();
        Self {
            sessions: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            opener: std::sync::Arc::new(move |open: &DesktopOpen| {
                start_desktop(&config, &data_dir, open)
            }),
            sink,
        }
    }

    /// Returns the sender of the frames of this connection.
    fn sink(&self) -> &tokio::sync::mpsc::UnboundedSender<String> {
        &self.sink
    }

    /// Opens one desktop and starts its reading task.
    ///
    /// The opener is a field, so this is the only place that starts a
    /// container. A test supplies an opener that connects to a fake listener on
    /// the loopback interface.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Busy`] when the session identifier is already
    /// open, and the error of the opener when the desktop does not start.
    async fn open_desktop(&self, open: &DesktopOpen) -> Result<(DesktopHandle, String, String)> {
        {
            let sessions = self
                .sessions
                .lock()
                .map_err(|_| AerieError::Internal("the desktop session map lock".to_owned()))?;
            if sessions.contains_key(&open.session_id) {
                return Err(AerieError::Busy(format!(
                    "the desktop session {} is already open",
                    open.session_id
                )));
            }
        }
        let opener = std::sync::Arc::clone(&self.opener);
        let request = open.clone();
        let connection = tokio::task::spawn_blocking(move || opener(&request))
            .await
            .map_err(|error| AerieError::Internal(format!("the desktop opener: {error}")))??;
        let terminal_id = RequestId::new().to_string();
        let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
        let handle = DesktopHandle {
            terminal_id: terminal_id.clone(),
            read_only: !open.input,
            framer: std::sync::Arc::new(std::sync::Mutex::new(rfb::Framer::new())),
            commands,
        };
        let inserted = {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| AerieError::Internal("the desktop session map lock".to_owned()))?;
            if sessions.contains_key(&open.session_id) {
                false
            } else {
                sessions.insert(open.session_id.clone(), handle.clone());
                true
            }
        };
        if !inserted {
            // A desktop that started during the race is stopped, so a refused
            // open does not leave a container behind.
            if let Some(stop) = connection.stop {
                let _ = tokio::task::spawn_blocking(move || stop.run()).await;
            }
            return Err(AerieError::Busy(format!(
                "the desktop session {} is already open",
                open.session_id
            )));
        }
        let started_image = connection.image.clone();
        let started_display = connection.display.clone();
        tokio::spawn(run_desktop(
            open.session_id.clone(),
            terminal_id,
            connection,
            receiver,
            std::sync::Arc::clone(&self.sessions),
            self.sink.clone(),
        ));
        Ok((handle, started_image, started_display))
    }

    /// Returns the handle of one open desktop.
    fn handle(&self, session_id: &str) -> Option<DesktopHandle> {
        self.sessions
            .lock()
            .ok()
            .and_then(|sessions| sessions.get(session_id).cloned())
    }
}

/// Opens one desktop and reports the result to the hub.
///
/// A refusal travels as `desktop.closed` with the reason, because the protocol
/// has no separate desktop error message.
async fn on_desktop_open(desktops: &Desktops, open: DesktopOpen) {
    match desktops.open_desktop(&open).await {
        Ok((handle, started_image, started_display)) => {
            tracing::info!(
                session_id = %open.session_id,
                terminal_id = %handle.terminal_id(),
                read_only = handle.read_only(),
                image = %started_image,
                display = %started_display,
                "desktop opened"
            );
            send_payload(
                desktops.sink(),
                Payload::DesktopOpened(DesktopOpened {
                    session_id: open.session_id,
                    terminal_id: handle.terminal_id().to_owned(),
                    container_image: started_image,
                    display: started_display,
                }),
            );
        }
        Err(error) => {
            tracing::warn!(session_id = %open.session_id, error = %error, "desktop refused");
            send_payload(
                desktops.sink(),
                Payload::DesktopClosed(DesktopClosed {
                    session_id: open.session_id,
                    exit_code: None,
                    message: Some(error.message().to_owned()),
                }),
            );
        }
    }
}

/// Sends input to one desktop, unless the session is view only.
fn on_desktop_input(desktops: &Desktops, input: DesktopInput) {
    let Some(handle) = desktops.handle(&input.session_id) else {
        tracing::warn!(
            session_id = %input.session_id,
            "no desktop with this identifier is open; input dropped"
        );
        return;
    };
    let data = match hex_decode(&input.data_hex) {
        Ok(data) => data,
        Err(error) => {
            tracing::warn!(
                session_id = %input.session_id,
                error = %error,
                "the desktop input is not hex; dropped"
            );
            return;
        }
    };
    if let Err(error) = handle.input(data) {
        tracing::warn!(session_id = %input.session_id, error = %error, "the desktop input was dropped");
    }
}

/// Carries one clipboard transfer.
///
/// A clipboard is never refused for its content: a paste that looks like a secret
/// is what a clipboard is for, and the hub records it. What is refused is a paste
/// the protocol cannot carry, and a paste on a session that cannot take input.
///
/// The text is not written to the stream as it stands. The stream is RFB, so a
/// paste is a `ClientCutText` message — a type byte, three bytes of padding, a
/// length, and the text — and writing raw text into a VNC connection corrupts it
/// from that byte onwards. The message also goes through [`DesktopHandle::input`]
/// rather than [`DesktopHandle::write`], because `ClientCutText` is classified as
/// input: a viewer that may not type may not paste either.
fn on_desktop_clipboard(desktops: &Desktops, clipboard: DesktopClipboard) {
    if clipboard.direction != "in" {
        // A copy out is already a message from the machine; the hub records it
        // and shows it. There is nothing to send back.
        send_payload(desktops.sink(), Payload::DesktopClipboard(clipboard));
        return;
    }
    let Some(handle) = desktops.handle(&clipboard.session_id) else {
        tracing::warn!(
            session_id = %clipboard.session_id,
            "no desktop with this identifier is open; clipboard dropped"
        );
        return;
    };
    let message = match client_cut_text(&clipboard.text) {
        Ok(message) => message,
        Err(reason) => {
            tracing::warn!(
                session_id = %clipboard.session_id,
                reason,
                "the clipboard text was not sent"
            );
            return;
        }
    };
    if let Err(error) = handle.input(message) {
        tracing::warn!(
            session_id = %clipboard.session_id,
            error = %error,
            "the clipboard text was dropped"
        );
    }
}

/// The most a paste may carry, in bytes of text.
///
/// It is the same limit the hub records against, checked here as well so that a
/// paste that cannot be recorded is also not sent.
const CLIPBOARD_MAX: usize = 64 * 1024;

/// Encodes one paste as an RFB `ClientCutText` message.
///
/// RFB carries cut text as ISO 8859-1, one byte per character. Text outside that
/// range has no representation, and refusing it is better than sending a
/// truncation the user did not choose.
///
/// # Errors
///
/// Returns the reason the text cannot be sent: a character outside Latin-1, a
/// length over [`CLIPBOARD_MAX`], or a length that does not fit the message.
fn client_cut_text(text: &str) -> std::result::Result<Vec<u8>, &'static str> {
    let mut body = Vec::with_capacity(text.len());
    for character in text.chars() {
        let code = u32::from(character);
        let Ok(byte) = u8::try_from(code) else {
            return Err("the text holds a character that RFB cannot carry");
        };
        body.push(byte);
    }
    if body.len() > CLIPBOARD_MAX {
        return Err("the text is over the clipboard limit");
    }
    let Ok(length) = i32::try_from(body.len()) else {
        return Err("the text is too long for the message");
    };
    let mut message = Vec::with_capacity(body.len() + 8);
    message.extend_from_slice(&[6, 0, 0, 0]);
    message.extend_from_slice(&length.to_be_bytes());
    message.extend_from_slice(&body);
    Ok(message)
}

/// Ends one desktop, because the hub sent `desktop.closed`.
fn on_desktop_closed(desktops: &Desktops, closed: DesktopClosed) {
    match desktops.handle(&closed.session_id) {
        Some(handle) => {
            if let Err(error) = handle.close() {
                tracing::warn!(
                    session_id = %closed.session_id,
                    error = %error,
                    "the desktop close was dropped"
                );
            }
        }
        None => {
            tracing::warn!(
                session_id = %closed.session_id,
                "no desktop with this identifier is open; close dropped"
            );
        }
    }
}

/// Reads one desktop stream and forwards its bytes and its end.
///
/// The task owns the stream. A command writes to the same stream, so input and
/// output share one task and one connection.
async fn run_desktop(
    session_id: String,
    terminal_id: String,
    connection: DesktopConnection,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<DesktopCommand>,
    sessions: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, DesktopHandle>>>,
    sink: tokio::sync::mpsc::UnboundedSender<String>,
) {
    let DesktopConnection { stream, stop, .. } = connection;
    let (mut reader, mut writer) = stream.into_split();
    let mut buffer = vec![0u8; DESKTOP_CHUNK_BYTES];
    let message = loop {
        tokio::select! {
            read = reader.read(&mut buffer) => match read {
                Ok(0) => break None,
                Ok(count) => send_payload(
                    &sink,
                    Payload::DesktopFrame(DesktopFrame {
                        session_id: session_id.clone(),
                        data_hex: hex_encode(&buffer[..count]),
                    }),
                ),
                Err(error) => {
                    break Some(format!("cannot read the desktop stream: {error}"));
                }
            },
            command = commands.recv() => match command {
                Some(DesktopCommand::Write(bytes)) => {
                    if let Err(error) = writer.write_all(&bytes).await {
                        break Some(format!("cannot write to the desktop stream: {error}"));
                    }
                }
                Some(DesktopCommand::Close) | None => break None,
            },
        }
    };
    if let Ok(mut map) = sessions.lock() {
        map.remove(&session_id);
    }
    if let Some(stop) = stop {
        let _ = tokio::task::spawn_blocking(move || stop.run()).await;
    }
    tracing::info!(session_id = %session_id, terminal_id = %terminal_id, "desktop closed");
    send_payload(
        &sink,
        Payload::DesktopClosed(DesktopClosed {
            session_id,
            exit_code: None,
            message,
        }),
    );
}

/// Starts the container of a desktop and connects to its VNC server.
///
/// The container is detached and publishes its VNC server on the loopback
/// interface at `5900 + display`, so the connection is local even when the
/// desktop image has a route out. The display lock is released when the start
/// fails, because a failed attempt must not hold the display.
fn start_desktop(
    config: &AgentConfig,
    data_dir: &Path,
    open: &DesktopOpen,
) -> Result<DesktopConnection> {
    let plan = crate::container::desktop_plan(config, data_dir)?;
    let lock = crate::container::desktop_lock(data_dir, &plan.display);
    let identifier_file = crate::container::desktop_cidfile(data_dir, &plan.display);
    let cleanup = || {
        let _ = std::fs::remove_file(&lock);
        let _ = std::fs::remove_file(&identifier_file);
    };
    let argv = crate::container::desktop_start_command(config, data_dir, &plan)
        .inspect_err(|_| cleanup())?;
    let output = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .map_err(|error| {
            cleanup();
            AerieError::Internal(format!(
                "the desktop on {} did not start: {error}",
                plan.display
            ))
        })?;
    let identifier = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || identifier.is_empty() {
        cleanup();
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(AerieError::Internal(format!(
            "the desktop on {} did not start: {reason}",
            plan.display
        )));
    }
    std::fs::write(&identifier_file, &identifier).map_err(|error| {
        cleanup();
        AerieError::Storage(format!(
            "desktop identifier file {}: {error}",
            identifier_file.display()
        ))
    })?;
    tracing::info!(
        session_id = %open.session_id,
        display = %plan.display,
        "desktop container started"
    );
    let number: u16 = plan
        .display
        .trim_start_matches(':')
        .parse()
        .map_err(|_| AerieError::Internal("the display is not a number".to_owned()))?;
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], VNC_PORT_BASE + number));
    let mut last = String::new();
    for attempt in 0..DESKTOP_CONNECT_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(DESKTOP_CONNECT_DELAY_MS));
        }
        match std::net::TcpStream::connect_timeout(
            &address,
            Duration::from_millis(DESKTOP_CONNECT_TIMEOUT_MS),
        ) {
            Ok(stream) => {
                // A published port accepts a connection before the server
                // behind it listens, so a connect that succeeds can end at
                // once. The server speaks first, so a peek that returns no
                // byte means the desktop is not ready yet.
                if !desktop_is_ready(&stream) {
                    last = format!("{address} accepted a connection and sent nothing");
                    continue;
                }
                stream.set_nonblocking(true).map_err(|error| {
                    cleanup();
                    AerieError::Internal(format!("the desktop stream: {error}"))
                })?;
                let stream = tokio::net::TcpStream::from_std(stream).map_err(|error| {
                    cleanup();
                    AerieError::Internal(format!("the desktop stream: {error}"))
                })?;
                return Ok(DesktopConnection {
                    stream,
                    stop: Some(DesktopStop {
                        argv: crate::container::desktop_stop_argv(plan.runtime, &identifier),
                        files: vec![lock, identifier_file],
                    }),
                    image: plan.image,
                    display: plan.display,
                });
            }
            Err(error) => last = error.to_string(),
        }
    }
    let (runtime, _) = crate::container::runtime(config)?;
    let stop = crate::container::desktop_stop_argv(runtime, &identifier);
    if let Some((program, args)) = stop.split_first() {
        let _ = std::process::Command::new(program).args(args).output();
    }
    cleanup();
    Err(AerieError::Internal(format!(
        "the desktop on {} did not answer on {address}: {last}",
        plan.display
    )))
}

/// Returns true when the VNC server behind a published port has spoken.
///
/// A container runtime opens the published port before the server behind it
/// listens, and a connection to the proxy ends at once. The RFB server sends
/// its version string first, so one byte in the buffer proves that the desktop
/// is ready. [`std::net::TcpStream::peek`] leaves the greeting for the reader
/// that follows.
fn desktop_is_ready(stream: &std::net::TcpStream) -> bool {
    if stream
        .set_read_timeout(Some(Duration::from_millis(DESKTOP_CONNECT_TIMEOUT_MS)))
        .is_err()
    {
        return false;
    }
    let mut byte = [0u8; 1];
    matches!(stream.peek(&mut byte), Ok(1..))
}

/// How often an open session resends the report of the pending changes.
///
/// An approval is issued by a person, so a minute is prompt. A shorter interval would send the
/// same list every few seconds for a machine that has nothing to report.
const PERSIST_REPORT_EVERY: Duration = Duration::from_secs(60);

/// Builds the report of the protected files that differ, or `None` when this machine protects
/// nothing.
///
/// A baseline that cannot be read is a warning and not a session failure: the report is how an
/// operator sees a change, and a machine that cannot report must still run jobs.
#[cfg(unix)]
fn persist_report(
    config: &AgentConfig,
    data_dir: &Path,
) -> Option<aerie_protocol::messages::PersistStatus> {
    if config.persist.paths.is_empty() {
        return None;
    }
    match crate::persist::scan(data_dir) {
        Ok(changes) => Some(aerie_protocol::messages::PersistStatus {
            pending: changes
                .into_iter()
                .map(|change| aerie_protocol::messages::PersistPending {
                    path: change.path,
                    baseline_hash: Some(change.expected),
                    live_hash: change.found,
                    summary: change.summary,
                })
                .collect(),
            // The kept history is hashes and approvals, and the copies stay here: an owner sees
            // what can be rolled back to without the hub holding any file (ADR 0035). A history
            // that cannot be read is a warning and not a failed report, like the baseline above.
            history: crate::persist::read_history(data_dir)
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "the kept persistence history could not be read");
                    Vec::new()
                })
                .into_iter()
                .map(|version| aerie_protocol::messages::PersistVersion {
                    path: version.path,
                    version_hash: version.sha256,
                    replaced_at: version.replaced_at,
                    replaced_by: version.replaced_by,
                })
                .collect(),
        }),
        Err(error) => {
            tracing::warn!(%error, "the persistence report could not be built");
            None
        }
    }
}

/// The persistence guard is Unix-only, so another platform never reports a protected change.
#[cfg(not(unix))]
fn persist_report(
    _config: &AgentConfig,
    _data_dir: &Path,
) -> Option<aerie_protocol::messages::PersistStatus> {
    None
}

/// Sends one report.
fn send_persist_report(
    outgoing: &tokio::sync::mpsc::UnboundedSender<String>,
    report: aerie_protocol::messages::PersistStatus,
) -> Result<()> {
    let frame = Envelope::new(Payload::PersistStatus(report));
    let _ = outgoing.send(String::from_utf8_lossy(&frame.to_bytes()?).into_owned());
    Ok(())
}

/// How often the agent looks for a capture that started or ended on this machine.
///
/// A capture runs in another process, so the only way this session learns about one is to look.
/// Two seconds is the compromise: a screen capture that takes a tenth of a second is missed
/// entirely, and a capture of a screen, a microphone, or a camera that lasts long enough to matter
/// appears almost at once. A shorter interval would be a stat of a directory ten times a second
/// for a banner.
pub const CAPTURE_STATE_EVERY: Duration = Duration::from_secs(2);

/// Sends the captures that started or ended since the last look.
///
/// The record directory is the channel between the capture process and this one
/// ([`crate::capture_state`]), and this function turns a change in it into frames. It is a
/// statement and not a stream: the caller keeps what it has already said, so an entry that is
/// still running is not sent again, and an entry that is gone is sent once with `active: false`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory cannot be read, and
/// [`AerieError::Protocol`] when a frame cannot be encoded.
pub fn sync_captures(
    outgoing: &tokio::sync::mpsc::UnboundedSender<String>,
    data_dir: &Path,
    sent: &mut std::collections::BTreeSet<(String, i64)>,
    now: i64,
) -> Result<()> {
    let running = crate::capture_state::live(data_dir, now)?;
    let mut current = std::collections::BTreeSet::new();
    for capture in &running {
        current.insert((capture.state.kind.clone(), capture.state.started));
        if !sent.contains(&(capture.state.kind.clone(), capture.state.started)) {
            send_capture_state(outgoing, capture.state.clone())?;
        }
    }
    for (kind, started) in sent.iter() {
        if !current.contains(&(kind.clone(), *started)) {
            send_capture_state(
                outgoing,
                aerie_protocol::messages::CaptureState {
                    kind: kind.clone(),
                    account: String::new(),
                    active: false,
                    started: *started,
                    ends: now,
                },
            )?;
        }
    }
    *sent = current;
    Ok(())
}

/// Sends one `capture.state` frame.
fn send_capture_state(
    outgoing: &tokio::sync::mpsc::UnboundedSender<String>,
    state: aerie_protocol::messages::CaptureState,
) -> Result<()> {
    let frame = Envelope::new(Payload::CaptureState(state));
    let _ = outgoing.send(String::from_utf8_lossy(&frame.to_bytes()?).into_owned());
    Ok(())
}

/// Stores the grants the hub sent, keeping only the ones this machine can verify.
///
/// A grant is verified here as well as when it is spent. The session is authenticated and a
/// grant that fails now would fail then, so this is a second check on the same fact — worth it
/// because what it prevents is an unverifiable grant sitting on disk for a week, which reads
/// like an approval to whoever opens the file.
#[cfg(unix)]
fn store_persist_grants(
    data_dir: &Path,
    machine_id: &str,
    grants: &[aerie_policy::grant::ApprovalGrant],
) -> Result<usize> {
    let mut accepted = Vec::new();
    let pinned = crate::pinned::load(data_dir)?;
    for grant in grants {
        if grant.body.machine_id != machine_id {
            tracing::warn!(
                approval_id = %grant.body.approval_id,
                "a persistence grant names another machine"
            );
            continue;
        }
        if grant.body.expires_at <= aerie_core::now_unix() {
            continue;
        }
        let Some(pinned) = pinned.as_ref() else {
            tracing::warn!("this machine has pinned no approval key, so no grant is stored");
            return Ok(0);
        };
        if pinned.key_id != grant.key_id {
            tracing::warn!(
                key = %grant.key_id,
                pinned = %pinned.key_id,
                "a persistence grant names a key this machine did not pin"
            );
            continue;
        }
        if grant.verify_signature(&pinned.verifying_key()?).is_err() {
            tracing::warn!(
                approval_id = %grant.body.approval_id,
                "a persistence grant failed its signature check"
            );
            continue;
        }
        accepted.push(grant.clone());
    }
    crate::persist::add_grants(data_dir, &accepted)
}

/// Another platform has no persistence guard, so no grant is stored there.
#[cfg(not(unix))]
fn store_persist_grants(
    _data_dir: &Path,
    _machine_id: &str,
    _grants: &[aerie_policy::grant::ApprovalGrant],
) -> Result<usize> {
    Ok(0)
}

// The desktop binds a fresh port on every launch and writes it to the local agent
// config. Only that port may change. A remote enrolment always pins its original URL.
fn session_url<'a>(enrolled: &'a str, configured: Option<&'a str>) -> &'a str {
    fn desktop_listener(url: &str) -> bool {
        url.strip_prefix("ws://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix("/agent"))
            .is_some_and(|port| {
                port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<std::num::NonZeroU16>().is_ok()
            })
    }
    match configured {
        Some(url) if desktop_listener(enrolled) && desktop_listener(url) => url,
        _ => enrolled,
    }
}

/// Runs one session: hello, welcome, then heartbeat until the hub closes.
///
/// A job runs in its own task, so a long job does not stop the heartbeat and a
/// second job can start while the first runs. Every frame goes through one
/// sink behind a mutex, because a WebSocket sink cannot be written from two
/// places at once.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the hub refuses the machine, and a
/// protocol error when the connection breaks.
pub async fn session(
    config: &AgentConfig,
    identity: &Identity,
    store: &aerie_store::Store,
    data_dir: &Path,
    bundle: &aerie_policy::PolicyBundle,
) -> Result<Disconnect> {
    let credential = format!(
        "{MACHINE_SCHEME} {}:{}",
        identity.machine_id, identity.secret
    );
    let endpoint = session_url(&identity.hub_url, config.hub_url.as_deref());
    let socket = dial(endpoint, &credential, config.hub_ca.as_deref()).await?;
    let (mut sink, mut incoming) = socket.split();
    sink.send(text(&hello(config))?)
        .await
        .map_err(|e| AerieError::Protocol(format!("send hello: {e}")))?;

    let welcome = next_envelope(&mut incoming).await?;
    let Payload::Welcome(Welcome {
        machine_id: assigned_machine_id,
        heartbeat_interval_secs,
        approval_public_key,
        approval_key_id,
        capabilities,
        ..
    }) = welcome.message
    else {
        if let Payload::Rejected(refused) = welcome.message {
            tracing::error!(reason = ?refused.reason, message = %refused.message, "hub refused this machine");
            return Ok(Disconnect::Refused);
        }
        return Err(AerieError::Protocol("expected welcome".to_owned()));
    };
    let capabilities = capabilities_from_welcome(&capabilities);
    // The hub names the machine it just authenticated. A welcome that names a
    // different machine is a hub answering for someone else, and this agent
    // must not take jobs on its behalf.
    if assigned_machine_id != identity.machine_id {
        tracing::error!(
            enrolled = %identity.machine_id,
            assigned = %assigned_machine_id,
            "the hub accepted this agent as another machine"
        );
        return Err(AerieError::Protocol(format!(
            "the hub assigned machine {assigned_machine_id}, and this agent enrolled as {}",
            identity.machine_id
        )));
    }
    // The key that verifies every grant this machine will accept. The first
    // welcome pins it; a later welcome that offers a different key is refused,
    // because an agent that accepted one would accept a new signature for the
    // same machine and the pin would mean nothing.
    let pinned = crate::pinned::pin_or_verify(data_dir, &approval_public_key, &approval_key_id)?;
    if pinned.is_none() {
        tracing::warn!(
            "this hub sent no approval key, so this machine will refuse every R2 and R3 job"
        );
    }
    tracing::info!(
        machine_id = %identity.machine_id,
        heartbeat_interval_secs,
        approval_key = %pinned.as_ref().map_or("none", |key| key.key_id.as_str()),
        capabilities = ?capabilities.names(),
        "session open"
    );

    let writer = std::sync::Arc::new(tokio::sync::Mutex::new(sink));
    let (outgoing, mut frames) = tokio::sync::mpsc::unbounded_channel::<String>();
    let pump = {
        let writer = std::sync::Arc::clone(&writer);
        tokio::spawn(async move {
            while let Some(text) = frames.recv().await {
                let mut guard = writer.lock().await;
                if guard.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
        })
    };

    // The report of a pending change is the agent's opening move in the approval exchange:
    // the hub cannot offer an approval for a file it has not been told about, and it answers
    // this frame with the grants it holds.
    let mut last_report = std::time::Instant::now();
    if let Some(report) = persist_report(config, data_dir) {
        send_persist_report(&outgoing, report)?;
    }

    let running = RunningJobs::new();
    // The jobs that are waiting for a secret before they may start. A job whose spec declares
    // one is held here, not started, until the owner answers: nothing runs with a value nobody
    // allowed.
    let awaiting = Awaiting::default();
    // A desktop is one VNC stream per session. The map is dropped with the
    // session, and every connection then stops its container.
    let desktops = Desktops::new(config, data_dir, outgoing.clone());
    // A terminal runs in its own task. The map holds the handle, so a frame
    // from the hub can reach the terminal that it names. The map is dropped
    // with the session, and every terminal then kills its process tree.
    #[cfg(unix)]
    let terminals: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, pty::PtyHandle>>,
    > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let integrity_hash = integrity_hash().to_owned();
    let interval = Duration::from_secs(u64::from(heartbeat_interval_secs.max(1)));
    let mut ticker = tokio::time::interval(interval);
    // A capture is a separate process, so the only way this session learns that one started is to
    // look at the record it wrote. The set is what has already been said, so a capture is
    // announced once and its end is announced once.
    let mut capture_ticker = tokio::time::interval(CAPTURE_STATE_EVERY);
    let mut announced_captures: std::collections::BTreeSet<(String, i64)> =
        std::collections::BTreeSet::new();
    let mut not_after = identity.not_after.or_else(|| recorded_expiry(data_dir));
    let mut pending_renewal: Option<RequestId> = None;
    let outcome = loop {
        tokio::select! {
            _ = ticker.tick() => {
                let beat = Envelope::new(Payload::Heartbeat(Heartbeat {
                    sent_at: aerie_core::now_unix(),
                    integrity_hash: integrity_hash.clone(),
                    load1: 0.0,
                }));
                let _ = outgoing.send(String::from_utf8_lossy(&beat.to_bytes()?).into_owned());
                // An approval issued while this session is open reaches the machine on
                // the next report. Once a minute is fast enough for a decision a person
                // made by hand, and slow enough to be free.
                if last_report.elapsed() >= PERSIST_REPORT_EVERY
                    && let Some(report) = persist_report(config, data_dir)
                {
                    send_persist_report(&outgoing, report)?;
                    last_report = std::time::Instant::now();
                }
                if pending_renewal.is_none() && renewal_due(not_after) {
                    let reply_to = RequestId::new();
                    let request = Envelope {
                        protocol: aerie_protocol::PROTOCOL_VERSION,
                        request_id: reply_to,
                        message: Payload::CertRenew(CertRenew { reply_to }),
                    };
                    let _ = outgoing.send(String::from_utf8_lossy(&request.to_bytes()?).into_owned());
                    pending_renewal = Some(reply_to);
                    tracing::info!("client certificate renewal requested");
                }
            }
            _ = capture_ticker.tick() => {
                if let Err(error) = sync_captures(
                    &outgoing,
                    data_dir,
                    &mut announced_captures,
                    aerie_core::now_unix(),
                ) {
                    tracing::warn!(%error, "a capture state report failed");
                }
            }
            frame = incoming.next() => {
                match frame {
                    None | Some(Ok(Message::Close(_))) => break Ok(Disconnect::Closed),
                    Some(Err(error)) => {
                        break Err(AerieError::Protocol(format!("read frame: {error}")));
                    }
                    Some(Ok(Message::Text(text))) => {
                        let envelope = match Envelope::from_bytes(text.as_bytes()) {
                            Ok(envelope) => envelope,
                            Err(error) => {
                                tracing::warn!(error = %error, "malformed frame dropped");
                                continue;
                            }
                        };
                        let request_id = envelope.request_id;
                        match envelope.message {
                            Payload::JobStart(start) => {
                                tracing::info!(job_id = %start.job_id, "job accepted");
                                // The store enforces the subtask caps when it starts the row. The
                                // wire is a second copy, and a value that could not have come
                                // from the store is refused here rather than run.
                                if let Some(subtask) = &start.subtask
                                    && (subtask.depth > 2 || subtask.budget_micros < 0)
                                {
                                    fail_held_job(
                                        &outgoing,
                                        &running,
                                        &start,
                                        "the subtask carries a depth or budget this agent refuses",
                                    );
                                    continue;
                                }
                                if !start.secrets.is_empty() {
                                    hold_for_secrets(HoldRequest {
                                        awaiting: awaiting.clone(),
                                        outgoing: outgoing.clone(),
                                        running: running.clone(),
                                        config: config.clone(),
                                        machine_id: identity.machine_id.to_string(),
                                        store: store.clone(),
                                        data_dir: data_dir.to_path_buf(),
                                        bundle: bundle.clone(),
                                        capabilities: capabilities.clone(),
                                        start,
                                    })?;
                                    continue;
                                }
                                let config = config.clone();
                                let store = store.clone();
                                let data_dir = data_dir.to_path_buf();
                                let bundle = bundle.clone();
                                let capabilities = capabilities.clone();
                                let out = outgoing.clone();
                                let receiver = running.start(&start.job_id.to_string());
                                let jobs = running.clone();
                                let machine_id = identity.machine_id.to_string();
                                tokio::spawn(async move {
                                    run_remote_job(RemoteJob {
                                        secrets: Vec::new(),
                                        config,
                                        machine_id,
                                        store,
                                        data_dir,
                                        bundle,
                                        capabilities,
                                        start,
                                        sink: out,
                                        cancel: receiver,
                                        running: jobs,
                                    })
                                    .await;
                                });
                            }
                            Payload::SecretAnswer(answer) => {
                                match on_secret_answer(&awaiting, &answer) {
                                    Ok(Some(HeldJob { start, items })) => start_held_job(
                                        HoldRequest {
                                            awaiting: awaiting.clone(),
                                            outgoing: outgoing.clone(),
                                            running: running.clone(),
                                            config: config.clone(),
                                            machine_id: identity.machine_id.to_string(),
                                            store: store.clone(),
                                            data_dir: data_dir.to_path_buf(),
                                            bundle: bundle.clone(),
                                            capabilities: capabilities.clone(),
                                            start,
                                        },
                                        items,
                                    ),
                                    Ok(None) => {}
                                    Err(error) => {
                                        tracing::warn!(%error, "a secret answer was refused");
                                    }
                                }
                            }
                            Payload::PersistGrants(grants) => {
                                let machine_id = identity.machine_id.to_string();
                                match store_persist_grants(
                                    data_dir,
                                    &machine_id,
                                    &grants.grants,
                                ) {
                                    Ok(0) => {}
                                    Ok(stored) => tracing::info!(
                                        stored,
                                        offered = grants.grants.len(),
                                        "persistence grants stored"
                                    ),
                                    Err(error) => {
                                        tracing::warn!(%error, "the grants could not be stored");
                                    }
                                }
                            }
                            Payload::JobCancel(stop) => {
                                // An unknown code must never freeze or hold a
                                // machine, so it maps to an owner cancel.
                                let cancel = Cancel::from_code(&stop.reason);
                                let landed =
                                    running.cancel(&stop.job_id.to_string(), cancel);
                                // The reason is part of the record. A stop that
                                // does not say why cannot be told apart from an
                                // owner cancel, and the freeze path needs that
                                // difference.
                                tracing::info!(
                                    job_id = %stop.job_id,
                                    landed,
                                    running = running.len(),
                                    reason = %stop.reason,
                                    cancel = %cancel.as_str(),
                                    "cancel requested"
                                );
                            }
                            Payload::FileRead(read) => {
                                let machine_id = identity.machine_id.to_string();
                                tracing::info!(path = %read.path, "file read requested");
                                let answer =
                                    answer_read(config, store, &machine_id, read).await;
                                let reply = Envelope {
                                    protocol: aerie_protocol::PROTOCOL_VERSION,
                                    request_id,
                                    message: answer,
                                };
                                let _ = outgoing
                                    .send(String::from_utf8_lossy(&reply.to_bytes()?).into_owned());
                            }
                            Payload::FileWrite(write) => {
                                let machine_id = identity.machine_id.to_string();
                                tracing::info!(path = %write.path, "file write requested");
                                let answer =
                                    answer_write(config, store, &machine_id, write).await;
                                let reply = Envelope {
                                    protocol: aerie_protocol::PROTOCOL_VERSION,
                                    request_id,
                                    message: answer,
                                };
                                let _ = outgoing
                                    .send(String::from_utf8_lossy(&reply.to_bytes()?).into_owned());
                            }
                            Payload::ContainerStart(start) => {
                                let machine_id = identity.machine_id.to_string();
                                tracing::info!(bot = %start.bot, "computer start requested");
                                let answer =
                                    answer_container_start(config, store, &machine_id, start)
                                        .await;
                                let reply = Envelope {
                                    protocol: aerie_protocol::PROTOCOL_VERSION,
                                    request_id,
                                    message: answer,
                                };
                                let _ = outgoing
                                    .send(String::from_utf8_lossy(&reply.to_bytes()?).into_owned());
                            }
                            Payload::ContainerStop(stop) => {
                                let machine_id = identity.machine_id.to_string();
                                tracing::info!(container = %stop.container, "computer stop requested");
                                let answer =
                                    answer_container_stop(config, store, &machine_id, stop).await;
                                let reply = Envelope {
                                    protocol: aerie_protocol::PROTOCOL_VERSION,
                                    request_id,
                                    message: answer,
                                };
                                let _ = outgoing
                                    .send(String::from_utf8_lossy(&reply.to_bytes()?).into_owned());
                            }
                            Payload::ContainerCheck(check) => {
                                let answer = answer_container_check(config, check).await;
                                let reply = Envelope {
                                    protocol: aerie_protocol::PROTOCOL_VERSION,
                                    request_id,
                                    message: answer,
                                };
                                let _ = outgoing
                                    .send(String::from_utf8_lossy(&reply.to_bytes()?).into_owned());
                            }
                            Payload::PtyOpen(request) => {
                                #[cfg(unix)]
                                {
                                    on_pty_open(
                                        PtyOpenContext {
                                            config: config.clone(),
                                            store: store.clone(),
                                            bundle: bundle.clone(),
                                            capabilities: capabilities.clone(),
                                            machine_id: identity.machine_id.to_string(),
                                            terminals: std::sync::Arc::clone(&terminals),
                                            sink: outgoing.clone(),
                                        },
                                        request,
                                    )
                                    .await;
                                }
                                #[cfg(not(unix))]
                                {
                                    let _ = config;
                                    refuse_terminal(
                                        &outgoing,
                                        request.terminal_id,
                                        "terminals are not available on this platform",
                                    );
                                }
                            }
                            Payload::PtyInput(input) => {
                                #[cfg(unix)]
                                on_terminal_input(&terminals, &outgoing, input);
                                #[cfg(not(unix))]
                                {
                                    let _ = input;
                                    refuse_terminal(
                                        &outgoing,
                                        input.terminal_id,
                                        "terminals are not available on this platform",
                                    );
                                }
                            }
                            Payload::PtyResize(request) => {
                                #[cfg(unix)]
                                on_terminal_resize(&terminals, &outgoing, request);
                                #[cfg(not(unix))]
                                {
                                    let _ = request;
                                    refuse_terminal(
                                        &outgoing,
                                        request.terminal_id,
                                        "terminals are not available on this platform",
                                    );
                                }
                            }
                            Payload::PtyClose(request) => {
                                #[cfg(unix)]
                                on_terminal_close(&terminals, &outgoing, request);
                                #[cfg(not(unix))]
                                {
                                    let _ = request;
                                    refuse_terminal(
                                        &outgoing,
                                        request.terminal_id,
                                        "terminals are not available on this platform",
                                    );
                                }
                            }
                            Payload::DesktopOpen(open) => {
                                on_desktop_open(&desktops, open).await;
                            }
                            Payload::DesktopInput(input) => {
                                on_desktop_input(&desktops, input);
                            }
                            Payload::DesktopClipboard(clipboard) => {
                                on_desktop_clipboard(&desktops, clipboard);
                            }
                            Payload::DesktopClosed(closed) => {
                                on_desktop_closed(&desktops, closed);
                            }
                            Payload::CertIssued(issued) => {
                                if pending_renewal == Some(issued.reply_to) {
                                    match store_renewed_certificate(data_dir, identity, &issued) {
                                        Ok(()) => not_after = Some(issued.not_after),
                                        Err(error) => {
                                            tracing::warn!(error = %error, "cannot store the renewed certificate");
                                        }
                                    }
                                    pending_renewal = None;
                                } else {
                                    tracing::warn!(reply_to = %issued.reply_to, "unexpected certificate answer; dropped");
                                }
                            }
                            Payload::Rejected(refused) => {
                                if pending_renewal == Some(request_id) {
                                    tracing::warn!(reason = ?refused.reason, message = %refused.message, "certificate renewal refused");
                                    pending_renewal = None;
                                }
                            }
                            Payload::Heartbeat(_) => {}
                            other => {
                                tracing::warn!(family = ?std::mem::discriminant(&other), "message family not handled yet");
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    };

    drop(outgoing);
    let _ = pump.await;
    outcome
}

/// Connects, and reconnects forever with exponential backoff and jitter.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] only when the hub refuses the machine,
/// because a refusal is permanent. Every other failure is retried.
/// The interval the watch runs at, or `None` when it does not start.
///
/// Two ways to want no watch: nothing is protected, or the operator set the interval to zero.
/// Both are the state this agent was in before the watch existed, and both are quiet on
/// purpose — a guard that warns about not being asked to guard is noise.
#[must_use]
pub fn watch_interval(config: &crate::config::PersistConfig) -> Option<Duration> {
    if config.paths.is_empty() || config.interval_secs == 0 {
        return None;
    }
    Some(Duration::from_secs(config.interval_secs))
}

/// Watches the protected paths for as long as the agent runs.
///
/// The check after a job was the whole of this machine's persistence guard, so a change made
/// between two jobs was reverted at the next job — hours later, or never on an idle machine.
/// This task looks at the same paths on a short interval and writes the same audit row, so
/// what a person reads does not depend on which loop found the change.
///
/// A baseline that does not exist is not an error: [`crate::persist::check`] returns nothing
/// to do for a path this machine has not been told to protect.
#[cfg(unix)]
pub async fn watch_persistence(
    config: AgentConfig,
    store: aerie_store::Store,
    data_dir: PathBuf,
    machine_id: String,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match watch_once(&config, &store, &data_dir, &machine_id).await {
            Ok(0) => {}
            Ok(count) => tracing::warn!(count, "a protected file changed between jobs"),
            Err(error) => {
                tracing::warn!(%error, "the persistence watch failed; the next tick retries")
            }
        }
    }
}

/// Runs one pass of the watch and returns how many files it put back.
///
/// Split out of the loop so a test can call it once instead of waiting for an interval.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the baseline names a copy that is missing,
/// and [`aerie_core::AerieError::Storage`] when an audit row cannot be written.
#[cfg(unix)]
pub async fn watch_once(
    config: &AgentConfig,
    store: &aerie_store::Store,
    data_dir: &Path,
    machine_id: &str,
) -> Result<usize> {
    let settled = crate::persist_approval::settle(config, machine_id, data_dir)?;
    let count = settled.approved.len() + settled.reverted.len();
    for (action, detail) in crate::persist_approval::audit_rows(&settled) {
        // The same rows the check after a job writes, so two readers of the chain see one
        // shape whatever found the change. `watcher` says which of the three triggers it was.
        let mut detail = detail;
        if let Some(object) = detail.as_object_mut() {
            object.insert("watcher".to_owned(), serde_json::Value::Bool(true));
        }
        aerie_store::append_audit(store.pool(), None, Some(machine_id), action, &detail).await?;
    }
    Ok(count)
}

pub async fn connect_forever(
    config: &AgentConfig,
    identity: &Identity,
    store: &aerie_store::Store,
    data_dir: &Path,
    bundle: &aerie_policy::PolicyBundle,
) -> Result<()> {
    use rand::Rng as _;
    // The watch outlives a session: a change made while the agent is reconnecting is still a
    // change somebody should know about.
    #[cfg(unix)]
    if let Some(interval) = watch_interval(&config.persist) {
        let store = store.clone();
        let dir = data_dir.to_path_buf();
        let machine_id = identity.machine_id.to_string();
        let watched = config.clone();
        tokio::spawn(async move {
            watch_persistence(watched, store, dir, machine_id, interval).await;
        });
    }
    let mut backoff = Duration::from_millis(500);
    loop {
        match session(config, identity, store, data_dir, bundle).await {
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

#[cfg(all(test, unix))]
mod persist_grant_tests {
    use super::*;
    use aerie_core::Nonce;
    use aerie_policy::grant::{ApprovalGrant, GrantBody};

    /// A seed, so the same key is used for the pin and the signature.
    const SEED: [u8; 32] = [3u8; 32];

    fn key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&SEED)
    }

    fn pin(dir: &Path) {
        let pinned = crate::pinned::PinnedKey {
            key_id: "key-1".to_owned(),
            public_key: aerie_core::hash::hex_encode(key().verifying_key().as_bytes()),
        };
        crate::pinned::save(dir, &pinned).unwrap();
    }

    fn grant(signing: &ed25519_dalek::SigningKey, machine: &str, id: &str) -> ApprovalGrant {
        let body = GrantBody {
            approval_id: id.to_owned(),
            machine_id: machine.to_owned(),
            action_hash: aerie_policy::grant::action_hash(&aerie_policy::grant::persist_argv(
                "/etc/ssh/sshd_config",
                "aa",
            )),
            approver_user_id: aerie_core::UserId::new(),
            nonce: Nonce::new(),
            expires_at: aerie_core::now_unix() + 600,
            single_use: true,
        };
        ApprovalGrant::sign(signing, "key-1", body).unwrap()
    }

    #[test]
    fn only_a_grant_this_machine_pinned_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        pin(dir.path());
        let forged = ed25519_dalek::SigningKey::from_bytes(&[4u8; 32]);
        let offered = vec![
            grant(&key(), "m-1", "good"),
            grant(&forged, "m-1", "forged"),
            grant(&key(), "m-2", "other-machine"),
        ];
        let stored = store_persist_grants(dir.path(), "m-1", &offered).unwrap();
        assert_eq!(stored, 1, "one grant is good, two are not");
        let held = crate::persist::grants(dir.path()).unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].body.approval_id, "good");

        // The file is the machine's own capability list, so it is not readable by
        // another user.
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join(crate::persist::GRANTS_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_machine_with_no_pinned_key_stores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let offered = vec![grant(&key(), "m-1", "good")];
        assert_eq!(
            store_persist_grants(dir.path(), "m-1", &offered).unwrap(),
            0
        );
        assert!(crate::persist::grants(dir.path()).unwrap().is_empty());
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_watch_puts_a_changed_file_back_and_records_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let protected = dir.path().join("authorized_keys");
        std::fs::write(&protected, b"ssh-ed25519 AAAA owner\n").unwrap();
        crate::persist::record(
            &data,
            &[protected.display().to_string()],
            crate::persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();

        let store = aerie_store::Store::open(&dir.path().join("aerie.db"))
            .await
            .unwrap();
        // Nothing changed, so nothing is reported.
        let config = AgentConfig {
            data_dir: Some(data.clone()),
            ..AgentConfig::default()
        };
        assert_eq!(
            watch_once(&config, &store, &data, "machine-1")
                .await
                .unwrap(),
            0
        );

        std::fs::write(&protected, b"ssh-ed25519 AAAA intruder\n").unwrap();
        assert_eq!(
            watch_once(&config, &store, &data, "machine-1")
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            std::fs::read(&protected).unwrap(),
            b"ssh-ed25519 AAAA owner\n",
            "the watcher did not put the file back"
        );
        // The row says a watcher found it, so a reader can tell it from the check after a job.
        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'persist.reverted'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(detail.contains("\"watcher\":true"), "{detail}");
        assert!(detail.contains("authorized_keys"), "{detail}");

        // A second pass has nothing to do, which is what makes the loop quiet.
        assert_eq!(
            watch_once(&config, &store, &data, "machine-1")
                .await
                .unwrap(),
            0
        );
        store.close().await;
    }

    #[test]
    fn a_capture_is_announced_once_and_its_end_is_announced_once() {
        // The record directory is the channel: another process writes a file, this session turns
        // it into frames. What the test holds to is that the frames are a statement of what is
        // running and not a heartbeat that repeats itself every two seconds.
        let dir = tempfile::tempdir().unwrap();
        let (outgoing, mut frames) = tokio::sync::mpsc::unbounded_channel::<String>();
        let mut sent = std::collections::BTreeSet::new();
        let path = crate::capture_state::record(dir.path(), "screen", "ryan", 100, 200).unwrap();

        sync_captures(&outgoing, dir.path(), &mut sent, 150).unwrap();
        let first = decode_capture(frames.try_recv().expect("a capture is announced"));
        assert!(first.active, "{first:?}");
        assert_eq!(first.kind, "screen");
        assert_eq!(first.account, "ryan");
        assert_eq!(first.started, 100);
        assert!(
            frames.try_recv().is_err(),
            "one capture is one frame, not one per tick"
        );

        sync_captures(&outgoing, dir.path(), &mut sent, 151).unwrap();
        assert!(
            frames.try_recv().is_err(),
            "a running capture is not re-sent"
        );

        std::fs::remove_file(&path).unwrap();
        sync_captures(&outgoing, dir.path(), &mut sent, 152).unwrap();
        let ended = decode_capture(frames.try_recv().expect("the end is announced"));
        assert!(!ended.active, "{ended:?}");
        assert_eq!(ended.kind, "screen");
        assert_eq!(ended.started, 100);
        assert!(frames.try_recv().is_err(), "the end is announced once");
    }

    /// The frame a capture report encodes, as the hub would read it.
    fn decode_capture(text: String) -> aerie_protocol::messages::CaptureState {
        let envelope = Envelope::from_bytes(text.as_bytes()).unwrap();
        match envelope.message {
            Payload::CaptureState(state) => state,
            other => panic!("expected a capture state, got {other:?}"),
        }
    }

    #[test]
    fn the_watch_starts_only_when_there_is_something_to_watch_and_an_interval() {
        let mut config = crate::config::PersistConfig::default();
        assert_eq!(watch_interval(&config), None, "nothing is protected");
        config.paths = vec!["/etc/ssh/sshd_config".to_owned()];
        assert_eq!(watch_interval(&config), Some(Duration::from_secs(5)));
        config.interval_secs = 0;
        assert_eq!(
            watch_interval(&config),
            None,
            "zero is the way to turn it off"
        );
        config.interval_secs = 30;
        assert_eq!(watch_interval(&config), Some(Duration::from_secs(30)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_machine_with_no_baseline_watches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let store = aerie_store::Store::open(&dir.path().join("aerie.db"))
            .await
            .unwrap();
        let config = AgentConfig {
            data_dir: Some(data.clone()),
            ..AgentConfig::default()
        };
        assert_eq!(
            watch_once(&config, &store, &data, "machine-1")
                .await
                .unwrap(),
            0
        );
        store.close().await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_desktop_loopback_port_can_change_after_enrolment() {
        use super::session_url;
        let old = "ws://127.0.0.1:43345/agent";
        let new = "ws://127.0.0.1:38577/agent";
        assert_eq!(session_url(old, Some(new)), new);
        assert_eq!(session_url(old, None), old);
        for other in [
            "wss://example.com/agent",
            "ws://localhost:80/agent",
            "ws://127.0.0.1:9000@server/agent",
            "ws://127.0.0.1:0/agent",
            "ws://127.0.0.1:65536/agent",
            "ws://127.0.0.1:80/other",
            "ws://127.0.0.1:80/agent?redirect=elsewhere",
        ] {
            assert_eq!(session_url(old, Some(other)), old);
            assert_eq!(session_url(other, Some(new)), other);
        }
    }

    /// The capabilities that the hub sends in its welcome frame, in the exact
    /// shape that `welcome_capabilities` in the hub produces: the baseline, then
    /// one granted name.
    ///
    /// The agent half of this exchange had no test, which is the shape of the
    /// defect that let an approved job be refused: each side was tested alone
    /// and neither test crossed the boundary. This one takes the hub's own
    /// output shape as its input.
    fn welcome_shape() -> Vec<String> {
        let mut names = aerie_policy::CapabilitySet::baseline().names();
        names.push("proc.pty".to_owned());
        names
    }

    #[test]
    fn a_hello_names_the_enrolled_machine() {
        // The hub answers with the machine it authenticated. The agent compares
        // that value with the identity it enrolled as, so the field has to be
        // the enrolled one and not something else.
        // A machine identifier is a UUID, so the fixture is one.
        let enrolled = "00000000-0000-4000-8000-000000000001";
        let config = AgentConfig {
            machine_id: Some(enrolled.to_owned()),
            ..AgentConfig::default()
        };
        let envelope = hello(&config);
        let aerie_protocol::Payload::Hello(hello) = envelope.message else {
            panic!("the hello frame is not a hello");
        };
        assert_eq!(
            hello.machine_id.map(|id| id.to_string()).as_deref(),
            Some(enrolled)
        );
    }

    #[test]
    fn the_welcome_gives_the_baseline_and_the_granted_names() {
        let capabilities = capabilities_from_welcome(&welcome_shape());
        assert!(capabilities.contains(aerie_policy::Capability::ProcPty));
        for capability in aerie_policy::CapabilitySet::baseline().names() {
            assert!(
                capabilities.contains(aerie_policy::Capability::from_name(&capability).unwrap()),
                "{capability} was dropped from the baseline"
            );
        }
    }

    #[test]
    fn an_unknown_name_from_the_hub_is_not_granted() {
        let mut names = welcome_shape();
        names.push("root.everything".to_owned());
        let capabilities = capabilities_from_welcome(&names);
        assert_eq!(
            capabilities.len(),
            aerie_policy::CapabilitySet::baseline().len() + 1,
            "an unknown name was granted"
        );
    }

    #[test]
    fn an_empty_welcome_grants_nothing() {
        let capabilities = capabilities_from_welcome(&[]);
        assert!(capabilities.is_empty(), "{:?}", capabilities.names());
    }

    #[test]
    fn the_hello_reports_the_baseline_and_not_the_hub_grants() {
        // The agent cannot know the grants before the hub sends them, so its
        // claim is the floor it enforces on its own. The hub is the authority
        // that adds to it, and it ignores this field.
        let config = AgentConfig::default();
        let envelope = hello(&config);
        let aerie_protocol::Payload::Hello(hello) = envelope.message else {
            panic!("the hello frame is not a hello");
        };
        assert_eq!(
            hello.capabilities,
            aerie_policy::CapabilitySet::baseline().names()
        );
    }

    #[tokio::test]
    async fn a_wss_url_is_a_tls_client_and_not_a_plain_socket() {
        // A plaintext listener answers a TLS handshake with bytes that are not
        // TLS. The error proves that the agent dials TLS for a `wss://` URL
        // rather than a plain socket: a plain connect would have succeeded.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            use tokio::io::AsyncWriteExt;
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        });
        let error = tokio_tungstenite::connect_async(format!("wss://{address}/agent"))
            .await
            .expect_err("a plaintext answer must not satisfy a TLS client");
        // What each platform says about a broken handshake differs: rustls reports the
        // TLS layer, and Windows reports the reset socket that carried it. Both mean the
        // client spoke TLS to a listener that does not, which is the claim.
        let text = error.to_string().to_lowercase();
        let refused_by_tls = text.contains("tls")
            || text.contains("corrupt")
            || text.contains("handshake")
            || text.contains("forcibly closed")
            || text.contains("connection reset");
        assert!(refused_by_tls, "{text}");
    }

    use super::*;

    #[tokio::test]
    async fn a_subtask_job_puts_its_identifier_on_the_secret_request() {
        // The job carries the subtask. The request the agent sends must name it, or the hub
        // cannot link the lease to the subtask and the card cannot say who asks.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (outgoing, mut received) = tokio::sync::mpsc::unbounded_channel();
        let start = subtask_start();
        hold_for_secrets(HoldRequest {
            awaiting: Awaiting::default(),
            outgoing,
            running: RunningJobs::new(),
            config: crate::config::AgentConfig::default(),
            machine_id: "00000000-0000-4000-8000-000000000001".to_owned(),
            store,
            data_dir: dir.path().to_path_buf(),
            bundle: aerie_policy::PolicyBundle::from_json(crate::doctor::DEFAULT_POLICY_BUNDLE)
                .unwrap(),
            capabilities: aerie_policy::CapabilitySet::baseline(),
            start,
        })
        .unwrap();
        let frame = received.try_recv().expect("one secret request was sent");
        let envelope = aerie_protocol::Envelope::from_bytes(frame.as_bytes()).unwrap();
        let aerie_protocol::Payload::SecretRequest(request) = envelope.message else {
            panic!("the agent sent something other than a secret request");
        };
        assert_eq!(request.subtask_id.as_deref(), Some("sub-1"));
        assert_eq!(request.reference, "secret://vault/db#password");
    }

    fn subtask_start() -> aerie_protocol::messages::JobStart {
        aerie_protocol::messages::JobStart {
            job_id: aerie_core::JobId::new(),
            argv: vec!["true".to_owned()],
            cwd: "/tmp".to_owned(),
            env: std::collections::BTreeMap::new(),
            timeout_secs: 5,
            network_policy: aerie_policy::NetworkPolicy::None,
            risk_class: aerie_policy::RiskClass::R0,
            grant: None,
            secrets: vec![aerie_protocol::messages::JobSecret {
                reference: "secret://vault/db#password".to_owned(),
                scope: "stdin".to_owned(),
                field: String::new(),
                purpose: "the subtask needs it".to_owned(),
            }],
            subtask: Some(aerie_protocol::messages::SubtaskJob {
                id: "sub-1".to_owned(),
                depth: 1,
                budget_micros: 0,
            }),
            container: None,
        }
    }

    #[test]
    fn a_cancel_code_maps_to_the_closed_set() {
        assert_eq!(Cancel::from_code("owner"), Cancel::Owner);
        assert_eq!(Cancel::from_code("fleet"), Cancel::Fleet);
        assert_eq!(Cancel::from_code("unclassified"), Cancel::Unclassified);
        // An unknown code must never freeze or hold a machine.
        assert_eq!(Cancel::from_code("cancelled by the user"), Cancel::Owner);
        assert_eq!(Cancel::from_code(""), Cancel::Owner);
    }

    #[tokio::test]
    async fn a_running_job_receives_the_cancel_code() {
        let running = RunningJobs::new();
        let receiver = running.start("job-1");
        assert!(running.cancel("job-1", Cancel::Unclassified));
        assert_eq!(*receiver.borrow(), Some(Cancel::Unclassified));
        assert!(!running.cancel("missing", Cancel::Owner));
    }

    /// Writes a CA PEM file and returns its path.
    fn ca_file(name: &str, pems: &[String]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, pems.concat()).unwrap();
        (dir, path)
    }

    /// Builds a self-signed certificate for `name` and returns its PEM.
    fn certificate_pem(name: &str) -> String {
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
        params.self_signed(&key).unwrap().pem()
    }

    #[test]
    fn a_missing_hub_ca_is_a_config_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing-ca.pem");
        let error = private_ca_config(&path).unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(
            error.message().contains("missing-ca.pem"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn an_empty_hub_ca_is_a_config_error() {
        let (_dir, path) = ca_file("empty-ca.pem", &[]);
        let error = private_ca_config(&path).unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(
            error.message().contains("empty-ca.pem"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn the_private_root_store_holds_only_the_file_certificates() {
        let (_dir, path) = ca_file(
            "hub-ca.pem",
            &[
                certificate_pem("hub-a.local"),
                certificate_pem("hub-b.local"),
            ],
        );
        let (_config, count) = private_ca_config(&path).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn no_ca_file_uses_the_public_roots() {
        assert!(matches!(hub_tls(None).unwrap(), HubTls::PublicRoots));
        let (_dir, path) = ca_file("hub-ca.pem", &[certificate_pem("hub.local")]);
        assert!(matches!(
            hub_tls(Some(&path)).unwrap(),
            HubTls::PrivateCa(_)
        ));
    }

    #[test]
    fn the_debug_form_hides_the_secret() {
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "ab".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
            not_after: None,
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
            not_after: None,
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
    fn renewal_is_due_only_inside_the_window() {
        let now = aerie_core::now_unix();
        assert!(renewal_due(Some(now + 60)));
        assert!(renewal_due(Some(now - 60)));
        assert!(!renewal_due(Some(now + RENEW_BEFORE + 60)));
        assert!(!renewal_due(None));
    }

    #[test]
    fn a_renewed_certificate_is_written_private() {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "aa".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
            not_after: None,
        };
        identity.save(dir.path()).unwrap();
        let issued = CertIssued {
            reply_to: RequestId::new(),
            cert_pem: "certificate".to_owned(),
            key_pem: "private-key".to_owned(),
            not_after: 123,
        };

        store_renewed_certificate(dir.path(), &identity, &issued).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.path().join(CLIENT_CERT_FILE)).unwrap(),
            "certificate"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(CLIENT_KEY_FILE)).unwrap(),
            "private-key"
        );
        assert_eq!(Identity::load(dir.path()).unwrap().not_after, Some(123));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in [CLIENT_CERT_FILE, CLIENT_KEY_FILE] {
                let mode = std::fs::metadata(dir.path().join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600);
            }
        }
    }

    #[tokio::test]
    async fn a_path_outside_the_roots_is_refused_with_no_audit_row() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("outside.txt");
        std::fs::write(&target, "secret").unwrap();
        let config = AgentConfig {
            allowed_roots: vec![root.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };

        let answer = answer_read(
            &config,
            &store,
            "machine",
            FileRead {
                request: RequestId::new(),
                path: target.to_string_lossy().into_owned(),
            },
        )
        .await;

        let Payload::FileResult(result) = answer else {
            panic!("expected a file result");
        };
        assert!(result.error.is_some());
        assert!(result.data_hex.is_empty());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn a_read_of_two_mebibytes_is_refused_as_config() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("big.bin");
        std::fs::write(&target, vec![b'a'; 2 * 1024 * 1024]).unwrap();
        let config = AgentConfig {
            allowed_roots: vec![root.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };

        let answer = answer_read(
            &config,
            &store,
            "machine",
            FileRead {
                request: RequestId::new(),
                path: target.to_string_lossy().into_owned(),
            },
        )
        .await;

        let Payload::FileResult(result) = answer else {
            panic!("expected a file result");
        };
        let error = result.error.unwrap();
        assert!(error.contains("configuration error"), "{error}");
        assert!(result.data_hex.is_empty());
    }

    #[tokio::test]
    async fn a_write_replaces_the_file_and_leaves_a_new_file_private() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("new.txt");
        let config = AgentConfig {
            allowed_roots: vec![root.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };

        let answer = answer_write(
            &config,
            &store,
            "machine",
            FileWrite {
                request: RequestId::new(),
                path: target.to_string_lossy().into_owned(),
                data_hex: aerie_core::hash::hex_encode(b"first"),
            },
        )
        .await;
        let Payload::FileResult(result) = answer else {
            panic!("expected a file result");
        };
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(std::fs::read(&target).unwrap(), b"first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let answer = answer_write(
            &config,
            &store,
            "machine",
            FileWrite {
                request: RequestId::new(),
                path: target.to_string_lossy().into_owned(),
                data_hex: aerie_core::hash::hex_encode(b"second"),
            },
        )
        .await;
        let Payload::FileResult(result) = answer else {
            panic!("expected a file result");
        };
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
        let entries = std::fs::read_dir(root.path()).unwrap().count();
        assert_eq!(entries, 1);
    }

    #[tokio::test]
    async fn a_world_readable_identity_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let identity = Identity {
            machine_id: MachineId::new(),
            secret: "ef".repeat(32),
            hub_url: "ws://127.0.0.1:1/agent".to_owned(),
            not_after: None,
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

    /// Starts a desktop against a fake VNC listener.
    ///
    /// The opener connects to the listener instead of starting a container, so
    /// the test needs no runtime and no VNC server. The returned receiver
    /// carries the bytes that the listener received.
    async fn desktop_against_fake_vnc(
        input: bool,
    ) -> (
        Desktops,
        tokio::sync::mpsc::UnboundedReceiver<String>,
        tokio::sync::oneshot::Receiver<Vec<u8>>,
        String,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (received, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0u8; 64];
            let count = socket.read(&mut buffer).await.unwrap_or(0);
            buffer.truncate(count);
            let _ = received.send(buffer);
        });
        let (sink, frames) = tokio::sync::mpsc::unbounded_channel();
        let desktops = Desktops {
            sessions: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            opener: std::sync::Arc::new(move |_: &DesktopOpen| {
                let stream = std::net::TcpStream::connect(address).map_err(|error| {
                    AerieError::Internal(format!("the fake VNC listener: {error}"))
                })?;
                stream.set_nonblocking(true).map_err(|error| {
                    AerieError::Internal(format!("the fake VNC listener: {error}"))
                })?;
                let stream = tokio::net::TcpStream::from_std(stream).map_err(|error| {
                    AerieError::Internal(format!("the fake VNC listener: {error}"))
                })?;
                Ok(DesktopConnection {
                    stream,
                    stop: None,
                    image: "example/vnc".to_owned(),
                    display: ":99".to_owned(),
                })
            }),
            sink,
        };
        let session_id = "desktop-for-a-test".to_owned();
        on_desktop_open(
            &desktops,
            DesktopOpen {
                session_id: session_id.clone(),
                image: "example/vnc".to_owned(),
                display: String::new(),
                input,
                cols: 1024,
                rows: 768,
            },
        )
        .await;
        (desktops, frames, receiver, session_id)
    }

    #[test]
    fn a_paste_is_a_client_cut_text_message() {
        let message = client_cut_text("hello").unwrap();
        assert_eq!(
            message,
            vec![6, 0, 0, 0, 0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o']
        );
    }

    #[test]
    fn a_paste_of_a_character_rfb_cannot_carry_is_refused() {
        // RFB cut text is one byte per character, so a character above Latin-1
        // has no representation and a truncation is not the user's choice.
        let refused = client_cut_text("cost \u{20ac}5");
        assert!(refused.is_err(), "a euro sign was sent as a cut text");
    }

    #[test]
    fn a_paste_over_the_limit_is_refused() {
        let text = "a".repeat(CLIPBOARD_MAX + 1);
        assert!(client_cut_text(&text).is_err());
        let exact = "a".repeat(CLIPBOARD_MAX);
        assert!(
            client_cut_text(&exact).is_ok(),
            "an allowed paste was refused"
        );
    }

    #[tokio::test]
    async fn a_view_only_desktop_refuses_a_paste() {
        let (desktops, mut frames, received, session_id) = desktop_against_fake_vnc(false).await;
        let _opened = first_frame(&mut frames).await;
        on_desktop_clipboard(
            &desktops,
            DesktopClipboard {
                session_id,
                direction: "in".to_owned(),
                text: "a password".to_owned(),
                sensitive_reason: String::new(),
            },
        );
        let delivered = tokio::time::timeout(Duration::from_millis(300), received).await;
        assert!(delivered.is_err(), "a view-only desktop accepted a paste");
    }

    #[tokio::test]
    async fn an_input_desktop_receives_a_paste_as_a_cut_text_message() {
        let (desktops, mut frames, received, session_id) = desktop_against_fake_vnc(true).await;
        let _opened = first_frame(&mut frames).await;
        let mut handshake = rfb_preamble();
        handshake.extend_from_slice(&update_request());
        on_desktop_input(
            &desktops,
            DesktopInput {
                session_id: session_id.clone(),
                data_hex: hex_encode(&handshake),
            },
        );
        on_desktop_clipboard(
            &desktops,
            DesktopClipboard {
                session_id,
                direction: "in".to_owned(),
                text: "hi".to_owned(),
                sensitive_reason: String::new(),
            },
        );
        let bytes = tokio::time::timeout(Duration::from_secs(2), received)
            .await
            .expect("the paste never reached the stream")
            .unwrap();
        let mut expected = handshake;
        expected.extend_from_slice(&[6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']);
        assert_eq!(bytes, expected);
    }

    #[tokio::test]
    async fn a_view_only_desktop_refuses_input() {
        let (desktops, mut frames, received, session_id) = desktop_against_fake_vnc(false).await;
        let Payload::DesktopOpened(opened) =
            Envelope::from_bytes(first_frame(&mut frames).await.as_bytes())
                .unwrap()
                .message
        else {
            panic!("the view-only desktop did not open");
        };
        assert_eq!(opened.session_id, session_id);

        on_desktop_input(
            &desktops,
            DesktopInput {
                session_id: session_id.clone(),
                data_hex: hex_encode(b"secret"),
            },
        );
        let delivered = tokio::time::timeout(Duration::from_millis(300), received).await;
        assert!(delivered.is_err(), "a view-only desktop accepted input");
    }

    /// The three writes a client makes before any typed message.
    fn rfb_preamble() -> Vec<u8> {
        b"RFB 003.008\n\x01\x01".to_vec()
    }

    /// The twenty bytes that ask for a pixel format.
    fn set_pixel_format() -> Vec<u8> {
        let mut message = vec![0_u8, 0, 0, 0];
        message.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        message
    }

    /// Four bytes and one encoding: what a client sends before asking for a frame.
    fn set_encodings() -> Vec<u8> {
        vec![2, 0, 0, 1, 0, 0, 0, 0]
    }

    /// Ten bytes that ask the server for an update. Without this nothing arrives.
    fn update_request() -> Vec<u8> {
        vec![3, 0, 0, 0, 0, 0, 0, 3, 2, 1]
    }

    /// Eight bytes that press a key: the message a view-only session must refuse.
    fn key_event() -> Vec<u8> {
        vec![4, 1, 0, 0, 0, 0, 0, 65]
    }

    #[tokio::test]
    async fn a_view_only_desktop_relays_the_handshake() {
        let (desktops, mut frames, received, session_id) = desktop_against_fake_vnc(false).await;
        let _opened = first_frame(&mut frames).await;

        // A view-only session used to refuse these, so the safe mode received no
        // image at all: RFB waits for the client before it sends anything.
        let mut handshake = rfb_preamble();
        handshake.extend_from_slice(&set_pixel_format());
        handshake.extend_from_slice(&set_encodings());
        handshake.extend_from_slice(&update_request());
        on_desktop_input(
            &desktops,
            DesktopInput {
                session_id,
                data_hex: hex_encode(&handshake),
            },
        );

        let bytes = tokio::time::timeout(Duration::from_secs(2), received)
            .await
            .expect("a view-only desktop refused the handshake")
            .unwrap();
        assert_eq!(bytes, handshake);
    }

    #[tokio::test]
    async fn a_view_only_desktop_refuses_a_key_event_and_relays_the_request_beside_it() {
        let (desktops, mut frames, received, session_id) = desktop_against_fake_vnc(false).await;
        let _opened = first_frame(&mut frames).await;

        let mut bytes = rfb_preamble();
        bytes.extend_from_slice(&update_request());
        bytes.extend_from_slice(&key_event());
        on_desktop_input(
            &desktops,
            DesktopInput {
                session_id,
                data_hex: hex_encode(&bytes),
            },
        );

        let delivered = tokio::time::timeout(Duration::from_secs(2), received)
            .await
            .expect("the update request beside the key event was refused too")
            .unwrap();
        let mut expected = rfb_preamble();
        expected.extend_from_slice(&update_request());
        assert_eq!(
            delivered, expected,
            "the key event reached the desktop stream"
        );
    }

    #[tokio::test]
    async fn an_input_desktop_forwards_input() {
        let (desktops, _frames, received, session_id) = desktop_against_fake_vnc(true).await;
        on_desktop_input(
            &desktops,
            DesktopInput {
                session_id,
                data_hex: hex_encode(b"hello"),
            },
        );
        let bytes = tokio::time::timeout(Duration::from_secs(2), received)
            .await
            .expect("the input did not reach the desktop stream")
            .unwrap();
        assert_eq!(bytes, b"hello");
    }

    /// Reads the next frame as text.
    async fn first_frame(frames: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
        frames.recv().await.expect("the desktop sent no frame")
    }

    #[tokio::test]
    async fn a_desktop_opened_names_the_image_and_the_display_the_machine_started() {
        // The hub records the image and the display for an operator, and it
        // cannot know either one: the display comes from this machine's lock
        // file and the image from this machine's configuration. So the report
        // has to carry them, and the hub has to be able to read them.
        let (_desktops, mut frames, _received, _session_id) = desktop_against_fake_vnc(false).await;
        let opened = first_frame(&mut frames).await;
        let envelope = aerie_protocol::Envelope::from_bytes(opened.as_bytes()).unwrap();
        let aerie_protocol::Payload::DesktopOpened(opened) = envelope.message else {
            panic!("the first frame is not desktop.opened");
        };
        assert_eq!(opened.container_image, "example/vnc");
        assert_eq!(opened.display, ":99");
    }
}
