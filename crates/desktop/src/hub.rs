// The hub, inside the application's own process.
//
// A person opens one program; the program starts its own hub on loopback with its own data
// directory. Nothing is spawned and no command is run, which is the point of the native front end
// (ADR 0030). The front end reaches this hub through the same HTTP API a remote client uses, so an
// embedded hub is not a privileged back door: it is the same surface, on `127.0.0.1`.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aerie_core::Result;

/// The data directory an application uses when nothing else names one.
///
/// The platform's own place for application data, so the application never writes beside the
/// binary and never needs a person to choose a path to get started.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "windows")
        && let Some(appdata) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(appdata).join("Aerie");
    }
    home.join(".local").join("share").join("aerie")
}

/// What the front end has to know about the hub it just started.
#[derive(Clone)]
pub struct Running {
    /// The address the API answers on, loopback only.
    pub address: String,
    /// The data directory, for the surfaces that show it.
    pub data_dir: PathBuf,
    /// Where this installation's master key lives: `file`, `platform store`, or `none`.
    ///
    /// It is a slot because the answer needs the store, and the store is opened on the hub's own
    /// thread; `start` returns before that has happened, and a second handle on one SQLite file is
    /// the lock the rest of this module avoids.
    pub key_method: Arc<std::sync::Mutex<&'static str>>,
    /// The loopback address the **agent** listener answers on, which is the one a machine enrols
    /// against. It is a second port: the agent protocol is a WebSocket session and the API is
    /// request and response, and the two have never shared a listener.
    ///
    /// It is a slot for the same reason the key method is: the port is bound on the hub's thread, and
    /// the window needs the answer before an agent can be pointed at it.
    pub agent_address: Arc<std::sync::Mutex<String>>,
    /// The per-launch secret the window sends as `x-aerie-owner-secret` (ADR 0069).
    ///
    /// Generated in memory by [`start`], handed to the embedded hub through
    /// [`aerie_hub::api::Options::owner_secret`], and never persisted or shown.
    pub owner_secret: String,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Running")
            .field("address", &self.address)
            .field("data_dir", &self.data_dir)
            .field("key_method", &self.key_method)
            .field("agent_address", &self.agent_address)
            .field("owner_secret", &"[REDACTED]")
            .finish()
    }
}

/// The per-launch secrets this window generated, keyed by the loopback authority they belong to.
///
/// It lives in process memory only. The window is the only holder: the embedded hub received its
/// copy through `Options::owner_secret`, and nothing writes the value to disk or to the UI.
///
/// In the application one hub is started per process, so this holds one entry for its lifetime.
/// The integration tests start several hubs in one process, so entries are keyed by address and
/// kept for the life of the test binary; re-registering the same address replaces its entry.
static WINDOW_SECRETS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::OnceLock::new();

fn secrets_guard()
-> Result<std::sync::MutexGuard<'static, std::collections::HashMap<String, String>>> {
    WINDOW_SECRETS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .map_err(|_| {
            aerie_core::AerieError::Storage("the window secret lock is poisoned".to_owned())
        })
}

/// The registry key for one hub target: its lower-case host and port.
fn authority_key(target: &aerie_hub::http::Target) -> String {
    format!("{}:{}", target.host.to_ascii_lowercase(), target.port)
}

fn remember_window_secret(address: &str, secret: &str) -> Result<()> {
    let target = aerie_hub::http::Target::parse(address)?;
    secrets_guard()?.insert(authority_key(&target), secret.to_owned());
    Ok(())
}

/// Returns the window secret registered for one running hub address.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the address is not a hub target this process started.
pub fn owner_secret_for(address: &str) -> Result<String> {
    let target = aerie_hub::http::Target::parse(address)?;
    secrets_guard()?
        .get(&authority_key(&target))
        .cloned()
        .ok_or_else(|| {
            aerie_core::AerieError::Config(format!(
                "no window secret is registered for {}",
                target.host
            ))
        })
}

/// Builds the command that launches the optional `aerie-orbit` child for a running hub.
///
/// The window secret travels only in the child's environment (`AERIE_OWNER_SECRET`), never in
/// argv, and the child presents it as `x-aerie-owner-secret` on `/window/scene` (ADR 0069).
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the address is not a hub target this process started.
pub fn orbit_command(binary: &std::path::Path, address: &str) -> Result<std::process::Command> {
    let mut command = std::process::Command::new(binary);
    command.arg("--hub").arg(format!("http://{address}"));
    command.env("AERIE_OWNER_SECRET", owner_secret_for(address)?);
    Ok(command)
}

/// The window's client for the hub it started: its loopback address and per-launch secret.
///
/// Every request the window builds goes through this type so the owner secret and the window's
/// loopback Origin are attached in one place (ADR 0069). `Debug` never prints the secret.
pub struct HubClient {
    target: aerie_hub::http::Target,
    secret: Option<String>,
}

impl std::fmt::Debug for HubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubClient")
            .field("target", &self.target)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl HubClient {
    /// Builds a client with an explicit secret, for the launch path and tests.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError`] when the address is not a `host:port` authority.
    pub fn new(address: &str, secret: &str) -> Result<Self> {
        Ok(Self {
            target: aerie_hub::http::Target::parse(address)?,
            secret: Some(secret.to_owned()),
        })
    }

    /// Builds the client for a target this process launched, or one with no secret for another.
    ///
    /// A target with no registered secret is a remote hub: the window holds no owner authority
    /// there and sends no secret (ADR 0069).
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError`] when the secret registry lock is poisoned.
    pub fn for_target(target: &aerie_hub::http::Target) -> Result<Self> {
        Ok(Self {
            target: target.clone(),
            secret: secrets_guard()?.get(&authority_key(target)).cloned(),
        })
    }

    /// Builds one `GET` request for the hub.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError`] when the request cannot be built.
    pub fn get_request(&self, path: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
        self.build("GET", path, headers, None)
    }

    /// Builds one `POST` request for the hub.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError`] when the request cannot be built.
    pub fn post_request(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        content_type: &str,
        body: &[u8],
    ) -> Result<Vec<u8>> {
        self.build("POST", path, headers, Some((content_type, body)))
    }

    fn build(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, &[u8])>,
    ) -> Result<Vec<u8>> {
        let mut owned: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        if let Some(secret) = &self.secret {
            owned.push((
                aerie_hub::api::OWNER_SECRET_HEADER.to_owned(),
                secret.clone(),
            ));
            owned.push(("Origin".to_owned(), origin_of(&self.target)));
        }
        let pairs: Vec<(&str, &str)> = owned
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let content_type = body.map_or("application/json", |(kind, _)| kind);
        aerie_hub::http::request(
            method,
            &self.target,
            path,
            &pairs,
            content_type,
            body.map(|(_, bytes)| bytes),
        )
    }

    /// Sends one built request to the hub.
    ///
    /// # Errors
    ///
    /// Returns the transport error of [`aerie_hub::http::exchange`].
    pub async fn exchange(&self, request: &[u8]) -> Result<aerie_hub::http::Response> {
        aerie_hub::http::exchange(&self.target, &aerie_hub::http::Limits::default(), request).await
    }
}

/// Returns the window's own origin for one hub target.
fn origin_of(target: &aerie_hub::http::Target) -> String {
    if target.host.contains(':') {
        format!("http://[{}]:{}", target.host, target.port)
    } else {
        format!("http://{}:{}", target.host, target.port)
    }
}

/// Builds one `GET` request through the window client.
fn get_request(
    target: &aerie_hub::http::Target,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<Vec<u8>> {
    HubClient::for_target(target)?.get_request(path, headers)
}

/// Builds one `POST` request through the window client.
fn post_request(
    target: &aerie_hub::http::Target,
    path: &str,
    headers: &[(&str, &str)],
    content_type: &str,
    body: &[u8],
) -> Result<Vec<u8>> {
    HubClient::for_target(target)?.post_request(path, headers, content_type, body)
}

/// Where an installation keeps its master key.
///
/// The presence of a key is the choice: a file means the file method, a live `keystore` envelope
/// means the platform credential store. The decision is this pure function so the matrix is tested
/// without a keyring, a database, or a GUI (ADR 0033).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyPlan {
    /// A key is already in the named place and nothing is to be done.
    Existing,
    /// Create a `0600` file.
    CreateFile,
    /// Create the key in the platform credential store and record an envelope.
    CreateInStore,
    /// No key anywhere and sealed credentials exist: refuse rather than invent one.
    Refuse {
        /// How many sealed credentials are at stake.
        sealed: u64,
    },
}

/// Chooses what to do about the master key.
///
/// `store_usable` is the probe's answer, so a machine with no keyring is the same case as a build
/// with no backend: the file is used. The refusal is the rule row 245 protects, and it now covers
/// both places a key can be.
#[must_use]
pub const fn key_plan(
    file_exists: bool,
    envelope_exists: bool,
    sealed: u64,
    store_usable: bool,
) -> KeyPlan {
    // A file that exists wins even when an envelope also exists: the installation was created with
    // the file, and switching methods on an existing key would be a second decision nobody asked
    // for.
    if file_exists {
        return KeyPlan::Existing;
    }
    if envelope_exists {
        // The key is in the store, so there is nothing to create. Whether it can be read is the
        // next question, and the sealer answers it rather than this function.
        return KeyPlan::Existing;
    }
    if sealed > 0 {
        return KeyPlan::Refuse { sealed };
    }
    if store_usable {
        KeyPlan::CreateInStore
    } else {
        KeyPlan::CreateFile
    }
}

/// Creates the key the hub seals stored credentials with, if this installation has none.
///
/// The installer makes one on a server; a person who double-clicks an icon has no installer, and
/// without the key the first run cannot store a provider key and says so. So the application makes
/// it beside the store it protects, in the platform credential store when one can hold it and at
/// `0600` when one cannot. A key that already exists is left exactly as it is: replacing it would
/// make every stored secret unreadable (ADR 0033).
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the key cannot be created or its permissions cannot be
/// set, and when this installation lost its key.
pub async fn ensure_master_key(data_dir: &Path, store: &aerie_store::Store) -> Result<()> {
    let path = data_dir.join("master.key");
    let envelope = aerie_store::master_key::has_keystore_envelope(store.pool()).await?;
    // A missing key beside stored credentials is not a first run: it is a key that was lost, and
    // making a new one would leave every sealed value unreadable with nothing to say so. The
    // difference between "nothing to lose" and "everything to lose" is one query.
    let sealed = aerie_store::providers::sealed_count(store.pool()).await?;
    // The count is a SQL count, so it is signed; the plan only needs to know whether it is zero.
    let sealed_count = u64::try_from(sealed).unwrap_or(0);
    match key_plan(
        path.exists(),
        envelope,
        sealed_count,
        platform_store_usable(),
    ) {
        KeyPlan::Existing => Ok(()),
        KeyPlan::Refuse { sealed } => Err(aerie_core::AerieError::Config(format!(
            "{} holds {sealed} sealed credential(s) but {} is missing and no key is in the \
             platform credential store; restore the key rather than creating a new one, because \
             a new key cannot open them",
            data_dir.display(),
            path.display()
        ))),
        KeyPlan::CreateFile => create_file(&path),
        KeyPlan::CreateInStore => match create_in_store(store, &path).await {
            Ok(()) => Ok(()),
            // The probe said the platform store worked, and it did work a moment ago: a session bus
            // that stops answering between the probe and the write is a machine that is busy, not a
            // machine that is broken. Nothing is sealed yet — that is what `CreateInStore` means —
            // so a file key loses nothing and is the difference between a window that opens and one
            // that refuses its first run. The method the window reports is read back from the disk,
            // so the surface still says which one it got.
            Err(error) if sealed_count == 0 => {
                tracing::warn!(
                    %error,
                    "the platform credential store refused the master key; using a file instead"
                );
                create_file(&path)
            }
            Err(error) => Err(error),
        },
    }
}

/// Writes the master key to its own file, readable only by this account.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Config`] when the key cannot be written or its mode cannot be
/// restricted.
fn create_file(path: &Path) -> Result<()> {
    aerie_store::MasterKey::load_or_create(path)
        .map_err(|e| aerie_core::AerieError::Config(format!("the master key: {e}")))?;
    // `load_or_create` writes with the mode the OS gives a new file. The key is the one thing here
    // that must not be readable by another account on the machine.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| aerie_core::AerieError::Config(format!("mode 0600: {e}")))?;
    }
    Ok(())
}

/// Creates a key in the platform credential store and records the envelope.
///
/// The file is deliberately not written as well: two copies of one secret are two things to lose,
/// and the file would silently become the weaker link.
#[cfg(feature = "keystore")]
async fn create_in_store(store: &aerie_store::Store, path: &Path) -> Result<()> {
    use rand::RngCore as _;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    // The label is the key's own path, hashed: two installations on one machine must not share an
    // entry, and two paths under the same parent share a prefix, so the hex of the path itself
    // would collide for exactly the installations that most need separating.
    let label = aerie_core::hash::sha256_hex(path.as_os_str().to_string_lossy().as_bytes())[..32]
        .to_owned();
    aerie_store::keystore::enrol_keystore(store.pool(), &label, &bytes).await?;
    Ok(())
}

/// Says so when this build cannot use a platform store, rather than failing the first run.
#[cfg(not(feature = "keystore"))]
async fn create_in_store(_store: &aerie_store::Store, _path: &Path) -> Result<()> {
    Err(aerie_core::AerieError::Config(
        "this build has no platform credential store backend".to_owned(),
    ))
}

/// Reports whether the platform credential store works on this machine.
///
/// The probe writes, reads, and deletes a random entry, so the answer is a fact about this machine
/// and not about what was compiled in. A failure is the file method's case, not an error.
#[must_use]
pub fn platform_store_usable() -> bool {
    #[cfg(feature = "keystore")]
    {
        match aerie_store::keystore::probe() {
            Ok(_) => true,
            Err(error) => {
                tracing::debug!(%error, "the platform credential store is not usable here");
                false
            }
        }
    }
    #[cfg(not(feature = "keystore"))]
    {
        false
    }
}

/// Names the method that holds this installation's key, for the surfaces to show.
#[must_use]
pub fn key_method(data_dir: &Path, envelope: bool) -> &'static str {
    if data_dir.join("master.key").is_file() {
        "file"
    } else if envelope {
        "platform store"
    } else {
        "none"
    }
}

/// A bound port and the listener that holds it.
///
/// The address has to be known before the server starts, because the front end shows it and the
/// window is drawn before the first request. The listener is therefore **kept** and handed to the
/// server (`api::serve_bound`), not released: a port that is chosen and then released is a port
/// another process may take in between, which under a load of parallel tests is not theoretical.
fn reserve_port() -> Result<(u16, TcpListener)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| aerie_core::AerieError::Config(format!("bind loopback: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| aerie_core::AerieError::Config(format!("read the bound port: {e}")))?
        .port();
    Ok((port, listener))
}

/// Starts the hub on loopback and returns what the window needs.
///
/// The server runs on its own runtime thread for the life of the process. It is deliberately not
/// tied to a window handle: a person closing the window closes the program, which ends the hub.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the store cannot be opened or the port cannot be bound.
pub fn start(data_dir: &Path) -> Result<Running> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        aerie_core::AerieError::Config(format!("create {}: {e}", data_dir.display()))
    })?;
    let (port, listener) = reserve_port()?;
    // Kept, and handed to the server below: `api::serve_bound` takes a listener the caller bound,
    // so the port the window shows is the port the hub is on with no window in between.
    let (agent_port, agent_listener) = reserve_port()?;
    // This one is *kept*. The agent listener already has an entry point that accepts a bound
    // listener (`transport::serve_until_with`), so there is no window in which the port is free for
    // somebody else and no reason to release it.
    let agent_address = format!("127.0.0.1:{agent_port}");
    let address = format!("127.0.0.1:{port}");
    // The per-launch capability secret: generated here in memory, known to the window and its
    // embedded hub, never written down or drawn (ADR 0069).
    let owner_secret = aerie_hub::api::generate_owner_secret()?;
    remember_window_secret(&address, &owner_secret)?;
    let dir = data_dir.to_path_buf();
    let key_slot = Arc::new(std::sync::Mutex::new("none"));
    let slot_for_thread = Arc::clone(&key_slot);
    let agent_slot = Arc::new(std::sync::Mutex::new(String::new()));
    let agent_slot_for_thread = Arc::clone(&agent_slot);
    let secret_for_thread = owner_secret.clone();

    std::thread::Builder::new()
        .name("aerie-hub-embedded".to_owned())
        .spawn(move || {
            let Some(runtime) = hub_runtime() else {
                return;
            };
            runtime.block_on(serve_hub(
                dir,
                listener,
                slot_for_thread,
                agent_slot_for_thread,
                agent_address,
                agent_listener,
                secret_for_thread,
            ));
        })
        .map_err(|e| aerie_core::AerieError::Config(format!("start the embedded hub: {e}")))?;

    Ok(Running {
        address,
        data_dir: data_dir.to_path_buf(),
        key_method: key_slot,
        agent_address: agent_slot,
        owner_secret,
    })
}

/// Builds the runtime the embedded hub runs on, or says why there is none.
fn hub_runtime() -> Option<tokio::runtime::Runtime> {
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => Some(runtime),
        Err(error) => {
            tracing::error!(%error, "the embedded hub has no runtime");
            None
        }
    }
}

/// The work of the hub's own thread: open the store, then serve both listeners.
///
/// Everything it needs is handed to it, because the window has already returned by the time it
/// runs and a person closing the window closes the program, which ends the hub.
async fn serve_hub(
    dir: PathBuf,
    listener: TcpListener,
    key_slot: Arc<std::sync::Mutex<&'static str>>,
    agent_slot: Arc<std::sync::Mutex<String>>,
    agent_address: String,
    agent_listener: TcpListener,
    owner_secret: String,
) {
    let store = match aerie_store::Store::open(&dir.join("hub.db")).await {
        Ok(store) => Arc::new(store),
        Err(error) => {
            tracing::error!(%error, dir = %dir.display(), "the embedded hub could not open its store");
            return;
        }
    };
    if let Err(error) = ensure_master_key(&dir, &store).await {
        tracing::error!(%error, "the embedded hub has no master key");
        return;
    }
    // Read back rather than assumed: the choice between the platform store and the file was made
    // above, and the window has to say which one it was (ADR 0033).
    *key_slot.lock().expect("the key method slot") = stored_key_method(&store, &dir).await;
    let config = load_provider(&store, &dir).await;
    // One registry for both listeners: the agent listener puts this machine in a slot when it
    // connects, and the window's `machine` read asks the same registry whether it is there now. Two
    // registries would be two answers, and the footer would show the one that is not the truth a
    // tool call uses.
    let sessions = aerie_hub::session::SessionRegistry::new();
    let options = aerie_hub::api::Options {
        ui_dir: None,
        allow_origins: Vec::new(),
        requests_per_minute: 0,
        data_dir: Some(dir.clone()),
        pass_through: true,
        sessions: Some(sessions.clone()),
        owner_secret: Some(owner_secret),
    };
    // The agent listener runs beside the API one, on its own port, because a machine has to be able
    // to enrol and connect to this hub for any tool call to have somewhere to run (ADR 0045). A
    // window that served only the API looked complete and could not run a command.
    //
    // No approval key is issued: an embedded hub has no operator at a terminal to hand one out, so a
    // job that needs an approval is refused with that reason. The refuse is the honest answer and
    // it is the one the approval work expects.
    let agent_context = std::sync::Arc::new(aerie_hub::transport::HubContext {
        store: (*store).clone(),
        registry: sessions,
        approval_public_key: String::new(),
        approval_key_id: String::new(),
        heartbeat_interval_secs: 15,
        spill_root: dir.join("job-output"),
        data_dir: dir.clone(),
        allowed_subnets: Vec::new(),
        draining: std::sync::atomic::AtomicBool::new(false),
    });
    *agent_slot.lock().expect("the agent address slot") = agent_address;
    let (_drain_tx, drain_rx) = tokio::sync::watch::channel(aerie_hub::hub_lease::Drain::Serve);
    // The admin channel is how work is queued on a machine — the command line uses it, and so does
    // a tool call. Without it an embedded hub can enrol a machine and still have no way to ask it
    // for anything.
    let admin = spawn_admin(dir.clone(), std::sync::Arc::clone(&agent_context));
    let agent = spawn_agent(agent_listener, agent_context, drain_rx);
    let Some(bound) = bind_for_server(listener) else {
        return;
    };
    if let Err(error) = aerie_hub::api::serve_bound(&store, bound, config, None, options).await {
        tracing::error!(%error, "the embedded hub stopped");
    }
    agent.abort();
    admin.abort();
}

/// Reads back the master key method, falling back to the file when it cannot be read.
async fn stored_key_method(store: &aerie_store::Store, dir: &Path) -> &'static str {
    match aerie_store::master_key::has_keystore_envelope(store.pool()).await {
        Ok(envelope) => key_method(dir, envelope),
        Err(error) => {
            tracing::warn!(%error, "the master key method could not be read");
            key_method(dir, false)
        }
    }
}

/// The provider is read once, at start, because that is when the hub builds the client it answers
/// with: a provider added after this point is visible in `/setup` and not in use until the
/// application is opened again.
async fn load_provider(store: &aerie_store::Store, dir: &Path) -> Option<aerie_llm::Config> {
    match installation_provider(store, dir).await {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(%error, "the installation provider could not be loaded");
            None
        }
    }
}

/// Starts the admin channel beside the API.
fn spawn_admin(
    dir: PathBuf,
    context: std::sync::Arc<aerie_hub::transport::HubContext>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(error) = aerie_hub::admin::serve(&dir, context).await {
            tracing::error!(%error, "the embedded admin channel stopped");
        }
    })
}

/// Starts the agent listener beside the API, on the port reserved above.
fn spawn_agent(
    listener: TcpListener,
    context: std::sync::Arc<aerie_hub::transport::HubContext>,
    drain_rx: tokio::sync::watch::Receiver<aerie_hub::hub_lease::Drain>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // The listener was bound synchronously, before there was a runtime to bind it in. Handing
        // it over needs it in non-blocking mode: the async listener drives it through the reactor,
        // and a blocking socket in that reactor is a refusal, not a warning.
        if let Err(error) = listener.set_nonblocking(true) {
            tracing::error!(%error, "the embedded agent listener is not non-blocking");
            return;
        }
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(error) => {
                tracing::error!(%error, "the embedded agent listener did not start");
                return;
            }
        };
        let served = aerie_hub::transport::serve_until_with(
            listener,
            context,
            None,
            drain_rx,
            // Nothing to wait for: the window is closing, and a job it dispatched ends with its
            // own exit code rather than with this process anyway.
            aerie_hub::transport::DrainBudget::default(),
        )
        .await;
        if let Err(error) = served {
            tracing::error!(%error, "the embedded agent listener stopped");
        }
    })
}

/// Puts the API's listener into non-blocking mode and hands it to the async server.
fn bind_for_server(listener: TcpListener) -> Option<tokio::net::TcpListener> {
    let bound = listener
        .set_nonblocking(true)
        .and_then(|()| tokio::net::TcpListener::from_std(listener));
    match bound {
        Ok(bound) => Some(bound),
        Err(error) => {
            tracing::error!(%error, "the embedded hub has no listener");
            None
        }
    }
}

/// Answers what the first-run surface should say, by asking the hub over its own API.
///
/// The window asks the same route a remote client would, rather than opening a second handle on the
/// store: two pools on one SQLite file is a lock waiting to happen, and the answer then disagrees
/// with the process that owns the file.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made or the answer is not the
/// shape the route documents.
pub async fn setup_state(address: &str) -> Result<aerie_hub::setup::Status> {
    // The server binds on its own thread, so the first request can arrive before it is listening.
    // Waiting for the answer is the honest way to say "the hub is up": a fixed sleep would be a
    // guess that is too short on a slow machine and wasted on a fast one.
    let target = aerie_hub::http::Target::parse(address)?;
    let mut last = None;
    for _ in 0..60 {
        match ask(&target).await {
            Ok(status) => return Ok(status),
            Err(error) => {
                last = Some(error);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        aerie_core::AerieError::Storage("the hub did not answer /setup".to_owned())
    }))
}

/// One request to the setup route.
async fn ask(target: &aerie_hub::http::Target) -> Result<aerie_hub::setup::Status> {
    let request = get_request(target, "/setup", &[])?;
    let answer =
        aerie_hub::http::exchange(target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Storage(format!(
            "the hub answered {} for /setup",
            answer.status
        )));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the setup answer: {e}")))
}

/// Issues the one token the first-run route demands.
///
/// The route exists before there is an account, so it asks for a value only the process that
/// started the hub can have. That process is this one: the token is minted here, kept in memory,
/// and never drawn, so a browser on the same machine cannot complete the wizard by finding the
/// port.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the store cannot be opened or the token cannot be
/// written.
pub async fn first_run_token(data_dir: &Path, holder: &str) -> Result<String> {
    let store = aerie_store::Store::open(&data_dir.join("hub.db")).await?;
    let token = aerie_store::enrolment::random_secret();
    let hash = aerie_store::enrolment::hash_secret(&token);
    let issued = aerie_store::setup_tokens::issue(
        store.pool(),
        aerie_store::setup_tokens::Purpose::FirstRun,
        "",
        "",
        &hash,
        holder,
        aerie_core::now_unix(),
    )
    .await;
    store.close().await;
    issued?;
    Ok(token)
}

/// Completes the first run, and says why when it cannot.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn complete_setup(address: &str, token: &str, form: &SetupForm) -> Result<()> {
    // The server binds on its own thread, so a submit that arrives before it listens would be a
    // connection refusal rather than an answer. Waiting on the setup route is the same wait the
    // rename and the chat use.
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({
        "name": form.name,
        "owner": form.owner,
        // The desktop first run does not ask for a password: the platform key store holds the
        // installation key. The route and the store create a passwordless owner.
        "password": "",
        "provider": form.provider(),
        "profile": form.profile,
        "pack": form.pack,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the form: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::setup::PATH,
        &[(aerie_hub::setup::TOKEN_HEADER, token)],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status == 200 {
        return Ok(());
    }
    // The route answers with the sentence a person needs, so it is shown rather than replaced.
    Err(aerie_core::AerieError::Invalid(reason(&answer.body)))
}

/// Renames the installation.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn rename(address: &str, name: &str) -> Result<String> {
    // The server binds on its own thread, so the first request can arrive before it listens. Asking
    // the setup route first waits for the hub without a sleep and without a second copy of the wait.
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let bytes = serde_json::to_vec(&serde_json::json!({ "name": name }))
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the name: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::api::RENAME_PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the rename answer: {e}")))?;
    Ok(parsed["name"].as_str().unwrap_or(name).to_owned())
}

/// One message in the window's conversation, in the shape the chat route takes.
///
/// The window holds the conversation in memory: this is a composer, and the hub keeps the record
/// when a conversation is stored. Nothing here is written to disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    /// `user` or `assistant`.
    pub role: &'static str,
    /// What was said.
    pub content: String,
    /// The bot that answered, or empty when the row has no recorded sender. Never sent to the model.
    pub sender: String,
    /// The mailbox thread this turn belongs to, or empty when it has none. Never sent to the model.
    pub thread_id: String,
    /// When the turn was stored or sent, in Unix seconds, or `0` for a row with no timestamp.
    /// Never sent to the model.
    pub created_at: i64,
}

/// Sends the conversation so far and returns the reply.
///
/// No key is sent. The hub the window started answers a loopback peer as the installation's owner,
/// which is what makes the window usable without a key command (ADR 0032). A hub that refuses says
/// so in a sentence, and that sentence is what the surface draws.
///
/// The request names the model `auto`, which asks the hub to choose: the provider and model come
/// from the installation's own rows, cheapest first, and the reply names the model that answered
/// (ADR 0036). A name like `aerie` is not a model any provider serves, and a window that sent one
/// was relying on the hub replacing it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn chat(address: &str, messages: &[ChatMessage]) -> Result<Reply> {
    chat_with(address, messages, &[], None, "").await
}

/// Sends the conversation with the files and the model the composer chose.
///
/// `model` is `None` for the hub's own choice — the router, cheapest capable first — and a model
/// name for "answer with this one". The hub applies it as a pin for this call only: the grants, the
/// region requirement, and the budget still decide whether it may answer (ADR 0038), so a name is a
/// request and not a way around a rule.
///
/// The attached files are folded into the **last user message**, each between its own markers, so a
/// provider sees one message with the documents in it rather than a shape it may not accept. The
/// transcript keeps them separate: the window draws the prompt and the names, so a 60 KB file does
/// not fill the conversation the person is reading.
///
/// # Errors
///
/// The same refusals as [`chat`], plus a hub that will not serve the model that was chosen.
pub async fn chat_with(
    address: &str,
    messages: &[ChatMessage],
    files: &[crate::attach::Attachment],
    model: Option<&str>,
    bot: &str,
) -> Result<Reply> {
    chat_in(address, messages, files, model, bot, "").await
}

/// Sends the conversation as the stored conversation it belongs to.
///
/// `conversation` is the stored identifier the window holds, or empty when the transcript has not
/// been stored yet. The hub reads it only from this machine and files any subtask the turn delegates
/// under it; without it the subtask is still a row, but the window has no tree to draw it in.
///
/// # Errors
///
/// The same refusals as [`chat_with`].
pub async fn chat_in(
    address: &str,
    messages: &[ChatMessage],
    files: &[crate::attach::Attachment],
    model: Option<&str>,
    bot: &str,
    conversation: &str,
) -> Result<Reply> {
    // Waits for the hub without a sleep, the way the rename does.
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    if files.iter().any(|f| f.png.is_some()) {
        let selected = model.ok_or_else(|| {
            aerie_core::AerieError::Invalid("Select a vision model before sending an image.".into())
        })?;
        let fit = model_fit(address, selected, "").await?;
        if !supports_vision(&fit, selected) {
            return Err(aerie_core::AerieError::Invalid(
                "Choose a model with verified vision support or remove the image.".into(),
            ));
        }
    }
    let body = chat_payload(messages, files, model);
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the conversation: {e}")))?;
    // The chosen model travels in a header of its own: a model in the body is a name the provider is
    // asked for, and the hub keeps that distinct from a person at this machine choosing (ADR 0038).
    // The bot is a header for the same reason the model is: the body's shape is OpenAI's and has no
    // room for either. The hub uses it to find the workspace and the container the tools run in, and
    // the provider never sees it.
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(model) = model.filter(|model| !model.is_empty()) {
        headers.push(("x-aerie-model", model));
    }
    if !bot.trim().is_empty() {
        headers.push(("x-aerie-bot", bot));
    }
    if !conversation.trim().is_empty() {
        headers.push(("x-aerie-conversation", conversation));
    }
    let request = post_request(
        &target,
        aerie_hub::api::CHAT_PATH,
        &headers,
        "application/json",
        &bytes,
    )?;
    // The embedded hub holds this response open across multiple model calls, tool jobs
    // and approval prompts. Stop uses a separate connection and remains available.
    let limits = aerie_hub::http::Limits {
        command_timeout: std::time::Duration::from_secs(15 * 60),
        ..Default::default()
    };
    let answer = aerie_hub::http::exchange(&target, &limits, &request).await?;
    if answer.status == 409 {
        // The hub's one 409 is a stopped turn. Keeping it a `Cancelled` preserves the difference
        // from a refusal: the window keeps the prompt in the transcript and says "Stopped".
        return Err(aerie_core::AerieError::Cancelled(reason(&answer.body)));
    }
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(refusal(
            answer.status,
            &answer.body,
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the chat answer: {e}")))?;
    // What the assistant did on the way, when the hub's tool loop ran the turn. An OpenAI client
    // ignores the key; the window draws it under the reply.
    let calls = parsed["aerie"]["calls"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| CallInfo {
                    tool: row["tool"].as_str().unwrap_or_default().to_owned(),
                    action: row["action"].as_str().unwrap_or_default().to_owned(),
                    decision: row["decision"].as_str().unwrap_or_default().to_owned(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let content = parsed["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    // A reply with neither words nor calls is not a reply. One with calls and no words **is** a turn:
    // the assistant acted and then had nothing to add.
    if content.is_empty() && calls.is_empty() {
        return Err(aerie_core::AerieError::Storage(
            "the hub answered with no reply".to_owned(),
        ));
    }
    Ok(Reply {
        content,
        calls,
        collaboration: collaboration_in(&parsed),
    })
}

/// Reads the access request a paused reply names, if it names one.
fn collaboration_in(parsed: &serde_json::Value) -> Option<CollaborationWait> {
    parsed
        .get("aerie")
        .and_then(|aerie| aerie.get("collaboration"))
        .and_then(serde_json::Value::as_object)
        .map(|value| CollaborationWait {
            request: text_in(value, "request"),
            target: text_in(value, "target"),
            provider: text_in(value, "provider"),
            model: text_in(value, "model"),
        })
        .filter(|wait| !wait.request.is_empty())
}

/// One string field of a JSON object, or empty.
fn text_in(value: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn supports_vision(fit: &ModelFit, selected: &str) -> bool {
    let mut matching = fit.models.iter().filter(|m| m.model == selected).peekable();
    matching.peek().is_some()
        && matching.all(|m| {
            m.capabilities
                .iter()
                .any(|c| c.eq_ignore_ascii_case("vision"))
        })
}

fn chat_payload(
    messages: &[ChatMessage],
    files: &[crate::attach::Attachment],
    model: Option<&str>,
) -> serde_json::Value {
    use base64::Engine as _;
    let text: Vec<_> = files.iter().filter(|f| f.png.is_none()).cloned().collect();
    let composition = compose(messages, &text);
    let mut rows = composition
        .iter()
        .map(|m| serde_json::json!({"role":m.role,"content":m.content}))
        .collect::<Vec<_>>();
    if files.iter().any(|f| f.png.is_some())
        && let Some(row) = rows.iter_mut().rfind(|r| r["role"] == "user")
    {
        let mut parts = vec![serde_json::json!({"type":"text","text":row["content"]})];
        for bytes in files.iter().filter_map(|file| file.png.as_ref()) {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
            parts.push(serde_json::json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}}));
        }
        row["content"] = parts.into();
    }
    serde_json::json!({"model":model.unwrap_or(aerie_hub::route::AUTO),"messages":rows})
}

/// Folds the attached files into the last user message.
///
/// The markers are plain text rather than a fenced block because a file may itself contain fences,
/// and a document that ends inside a code fence is a document a model reads half of. The name is
/// the file's own name and never its path.
///
/// Nothing is appended when there are no files, so a conversation without one is byte-for-byte what
/// it was before this existed.
#[must_use]
pub fn compose(messages: &[ChatMessage], files: &[crate::attach::Attachment]) -> Vec<ChatMessage> {
    let mut composed: Vec<ChatMessage> = messages.to_vec();
    if files.is_empty() {
        return composed;
    }
    let Some(last) = composed.iter_mut().rfind(|message| message.role == "user") else {
        return composed;
    };
    let mut content = String::with_capacity(
        last.content.len() + files.iter().map(|file| file.text.len() + 64).sum::<usize>(),
    );
    content.push_str(&format!(
        "The person attached {} file{}. Their contents follow.\n",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    ));
    for file in files {
        content.push_str(&format!(
            "\n<<<FILE {}>>>\n{}\n<<<END {}>>>\n",
            file.name,
            file.text.trim_end_matches('\n'),
            file.name
        ));
    }
    content.push('\n');
    content.push_str(&last.content);
    last.content = content;
    composed
}

/// The model names the composer can offer, without repeats, in name order.
///
/// They come from the providers the installation stores, which is the same list the Settings surface
/// shows: a name offered here is a name some enabled provider serves, so choosing it cannot fail for
/// the reason "nobody serves that".
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub cannot be asked.
pub async fn models(address: &str) -> Result<Vec<String>> {
    let mut names: Vec<String> = providers(address)
        .await?
        .into_iter()
        .filter(|provider| provider.enabled)
        .flat_map(|provider| provider.models)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// One model the picker can draw, with what it costs and what it claims.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct FitModel {
    /// The provider that serves it.
    pub provider: String,
    /// The model.
    pub model: String,
    /// Input price, in millionths of a dollar per million tokens.
    pub input_micros_per_million: Option<i64>,
    /// Output price, in millionths of a dollar per million tokens.
    pub output_micros_per_million: Option<i64>,
    /// A discount in whole percent.
    pub discount_percent: i64,
    /// True when the price row says the model costs nothing.
    pub free: bool,
    /// True when the provider is on loopback, where a call costs the operator nothing.
    pub local: bool,
    /// How well evidenced the price is: `reported`, `published`, or `unknown`.
    pub confidence: String,
    /// The quality score a person recorded, or zero when none was.
    pub quality: i64,
    /// The capability words the model claims.
    pub capabilities: Vec<String>,
    /// What one assumed call would cost, or `None` when the model is unpriced.
    pub estimate_micros: Option<i64>,
}

/// The model the router would choose now, and why.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ModelChoice {
    /// The provider.
    pub provider: String,
    /// The model.
    pub model: String,
    /// `cheapest`, `only-candidate`, `unpriced`, or `pinned`.
    pub reason: String,
    /// What one assumed call would cost.
    pub estimate_micros: Option<i64>,
}

/// A cheaper model that could do the same work.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Suggestion {
    /// The provider of the cheaper model.
    pub provider: String,
    /// The cheaper model.
    pub model: String,
    /// What it would cost.
    pub estimate_micros: Option<i64>,
    /// What the current model would cost.
    pub current_micros: Option<i64>,
    /// The difference, when both sides have a price.
    pub saving_micros: Option<i64>,
    /// Why the cheaper one is admissible.
    pub reason: String,
}

/// The picker's facts: the admitted models, the chosen one, and a suggestion.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ModelFit {
    /// The task class the answer is about.
    pub task_class: String,
    /// Every model the owner may route to, with its price and claims.
    pub models: Vec<FitModel>,
    /// What the router would choose now.
    pub chosen: Option<ModelChoice>,
    /// A cheaper model, unless a person answered `deny-always` for the class.
    pub suggestion: Option<Suggestion>,
    /// Models that were listed and refused, each as `provider/model: why`.
    pub refused: Vec<String>,
    /// The installation's latency ceiling, or `None` when every class is admitted.
    pub max_latency: Option<String>,
}

/// Reads what the model picker shows: prices, the chosen model, and a right-sizing suggestion.
///
/// `model` empty asks what the router would choose now. `provider` may stay empty; a model two
/// providers serve is not suggested against, because the window would be guessing.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn model_fit(address: &str, model: &str, provider: &str) -> Result<ModelFit> {
    let target = aerie_hub::http::Target::parse(address)?;
    let mut path = format!(
        "{}?task_class={}",
        aerie_hub::model_choice::PATH,
        encode_query(aerie_hub::model_choice::DEFAULT_TASK_CLASS)
    );
    if !model.is_empty() {
        path.push_str("&model=");
        path.push_str(&encode_query(model));
    }
    if !provider.is_empty() {
        path.push_str("&provider=");
        path.push_str(&encode_query(provider));
    }
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the model fit answer: {e}")))
}

/// Remembers one answer to a right-sizing suggestion.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn remember_preference(address: &str, task_class: &str, decision: &str) -> Result<()> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "task_class": task_class, "decision": decision });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the answer: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::model_choice::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(())
}

/// Percent-encodes one query value, keeping only the unreserved characters.
fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Reads one of the hub's read-only surfaces for the window.
///
/// The window is not an administrator and holds no key: the hub answers a loopback peer on its
/// `/window/` prefix, which is a read and only a read (ADR 0032). The name is one of the admin
/// reads, and the answer is that read's body unchanged, so a surface here cannot show something the
/// admin page would not.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn window_view(address: &str, surface: &str) -> Result<serde_json::Value> {
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("{}{surface}", aerie_hub::api::WINDOW_PATH_PREFIX);
    // A surface name is one segment, except the run-history read `/window/trace/runs`.
    let trace_runs = surface == "trace/runs" || surface.starts_with("trace/runs?");
    if surface.is_empty() || (surface.contains('/') && !trace_runs) {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{surface} is not a hub surface"
        )));
    }
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the {surface} answer: {e}")))
}

/// One subtask in a conversation's tree, as the window draws it.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct SubtaskInfo {
    /// The subtask's identifier.
    pub id: String,
    /// The subtask that asked for this one, when there is one.
    pub parent: Option<String>,
    /// Zero for work the conversation asked for, one more than the parent otherwise.
    pub depth: i32,
    /// One of the closed kinds.
    pub kind: String,
    /// `running`, `done`, or `failed`.
    pub state: String,
    /// A redacted, clipped summary of the input.
    pub input_summary: String,
    /// A redacted, clipped summary of the answer.
    pub answer_summary: String,
    /// The provider that answered.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// Tokens spent by every call the subtask made.
    pub tokens: i64,
    /// What it cost, in millionths of a dollar.
    pub cost_micros: i64,
    /// The failure sentence, when it failed.
    pub result: String,
    /// When it started.
    pub created_at: i64,
    /// When it finished.
    pub finished_at: Option<i64>,
}

/// Reads one conversation's subtask tree from the window's loopback view.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn subtasks(address: &str, conversation: &str) -> Result<Vec<SubtaskInfo>> {
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!(
        "{}subtasks?conversation={}",
        aerie_hub::api::WINDOW_PATH_PREFIX,
        encode_query(conversation)
    );
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the subtask tree: {e}")))?;
    serde_json::from_value(parsed["subtasks"].clone())
        .map_err(|e| aerie_core::AerieError::Storage(format!("the subtask rows: {e}")))
}

/// Asks the hub to stop the current turn.
///
/// This is the window's one write on a running turn. It names no run: the hub's current turn is the
/// one the window started. `false` means the turn had already ended when the request arrived — a
/// race the window retries briefly, because the person pressed Stop while the turn was visibly
/// running.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the request for a reason other than
/// "nothing is running", or cannot be reached.
pub async fn cancel(address: &str) -> Result<bool> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::api::CANCEL_PATH,
        &[],
        "application/json",
        b"{}",
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    match answer.status {
        200 => Ok(true),
        404 => Ok(false),
        _ => Err(aerie_core::AerieError::Invalid(refusal(
            answer.status,
            &answer.body,
        ))),
    }
}

/// Queues one message for a conversation, returning its identifier and how many now wait.
///
/// The window sends this instead of a second chat request while a reply is on its way: two turns
/// racing answer a question the first is about to make irrelevant (§7.49.238).
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn enqueue(address: &str, conversation: &str, message: &str) -> Result<(String, i64)> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "conversation": conversation, "message": message });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the message: {e}")))?;
    let request = post_request(&target, "/v1/queue", &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the queue answer: {e}")))?;
    let id = parsed["id"]
        .as_str()
        .ok_or_else(|| {
            aerie_core::AerieError::Storage("the queue answer names no message".to_owned())
        })?
        .to_owned();
    Ok((id, parsed["waiting"].as_i64().unwrap_or(0)))
}

/// Returns how many messages wait for a conversation, and the first of them.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn queue_head(
    address: &str,
    conversation: &str,
) -> Result<(i64, Option<(String, String)>)> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/v1/queue?conversation={conversation}");
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the queue answer: {e}")))?;
    let waiting = parsed["waiting"].as_i64().unwrap_or(0);
    let head = parsed["messages"]
        .as_array()
        .and_then(|messages| messages.first())
        .and_then(|message| {
            Some((
                message["id"].as_str()?.to_owned(),
                message["body"].as_str()?.to_owned(),
            ))
        });
    Ok((waiting, head))
}

/// Claims the first waiting message of a conversation, or `None` when none waits.
///
/// The claim is the hub's, not the window's: it marks the message sent, so a window that restarts
/// mid-drain cannot read the same message twice.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn queue_claim(address: &str, conversation: &str) -> Result<Option<(String, String)>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "conversation": conversation });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the claim: {e}")))?;
    let request = post_request(&target, "/v1/queue/next", &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the claim answer: {e}")))?;
    match (parsed["id"].as_str(), parsed["body"].as_str()) {
        (Some(id), Some(body)) => Ok(Some((id.to_owned(), body.to_owned()))),
        _ => Ok(None),
    }
}

/// One stored conversation, as the history panel draws it.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ConversationSummary {
    /// The conversation identifier.
    pub id: String,
    /// The stored title, including the bot prefix.
    pub title: String,
    /// The title without the bot prefix.
    pub subject: String,
    /// The bot the conversation is held with.
    pub bot: String,
    /// When it was created, in Unix seconds.
    pub created_at: i64,
    /// When its newest message was stored, in Unix seconds.
    pub updated_at: i64,
    /// How many messages it holds.
    pub message_count: i64,
}

/// One stored message.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct StoredMessage {
    /// `user` or `assistant`.
    pub role: String,
    /// What was said.
    pub content: String,
    /// The bot that answered, or empty for an older row.
    pub sender: String,
    /// The mailbox thread the turn belongs to, or empty when it has none.
    pub thread_id: String,
    /// When the hub stored the turn, in Unix seconds, or `0` when the route did not send one.
    pub created_at: i64,
}

/// One conversation with its messages, as the history route answers.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct StoredConversation {
    /// The conversation's own row.
    pub conversation: ConversationSummary,
    /// Its messages, oldest first.
    pub messages: Vec<StoredMessage>,
}

/// Lists the owner's stored conversations for one bot, newest first.
///
/// The bot scopes the list: a conversation belongs to the persona it was held
/// with, and the window shows the selected bot's last few.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn conversations(address: &str, bot: &str) -> Result<Vec<ConversationSummary>> {
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!(
        "{}?bot={}",
        aerie_hub::conversations::PATH,
        encode_query(bot)
    );
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the conversation list: {e}")))?;
    serde_json::from_value(parsed["conversations"].clone())
        .map_err(|e| aerie_core::AerieError::Storage(format!("the conversation list rows: {e}")))
}

/// Creates a stored conversation for one bot and returns it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn new_conversation(
    address: &str,
    bot: &str,
    title: &str,
) -> Result<ConversationSummary> {
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "bot": bot, "title": title });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the conversation: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::conversations::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the new conversation: {e}")))?;
    serde_json::from_value(parsed["conversation"].clone())
        .map_err(|e| aerie_core::AerieError::Storage(format!("the new conversation row: {e}")))
}

/// Reads one stored conversation and its messages.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn conversation(address: &str, id: &str) -> Result<StoredConversation> {
    setup_state(address).await?;
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("{}{id}", aerie_hub::conversations::ITEM_PREFIX);
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the conversation: {e}")))
}

/// Appends one turn to a stored conversation.
///
/// The role is `user` or `assistant`; a tool call is not a turn and is not
/// stored here.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn append_turn(
    address: &str,
    id: &str,
    role: &str,
    content: &str,
) -> Result<Option<String>> {
    append_turn_with(address, id, role, content, "", "").await
}

/// Appends one turn with the sender and mailbox thread metadata the window knows.
///
/// The metadata is stored beside the turn for the transcript; the chat request still sends only
/// role and content to the model.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn append_turn_with(
    address: &str,
    id: &str,
    role: &str,
    content: &str,
    sender: &str,
    thread_id: &str,
) -> Result<Option<String>> {
    let answer = post_turn(address, id, false, role, content, sender, thread_id).await?;
    Ok(answer["conversation"]["title"].as_str().map(str::to_owned))
}

/// Replaces the newest stored answer with another one.
///
/// The window's retry asks the same question again and shows the new answer where the old one was,
/// so the stored conversation stays what the person read. Returns `false` when the conversation had
/// no answer to replace, which the caller turns into an append rather than a lost reply.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn replace_last_answer(address: &str, id: &str, content: &str) -> Result<bool> {
    replace_last_answer_with(address, id, content, "", "").await
}

/// Replaces the newest stored answer and updates its sender/thread when supplied.
///
/// Empty metadata leaves the stored answer's existing sender and thread in place, which is what a
/// retry needs when the turn did not carry a new identity.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn replace_last_answer_with(
    address: &str,
    id: &str,
    content: &str,
    sender: &str,
    thread_id: &str,
) -> Result<bool> {
    let answer = post_turn(address, id, true, "assistant", content, sender, thread_id).await?;
    Ok(answer["replaced"].as_bool().unwrap_or(false))
}

/// Writes one turn, or the replacement of the newest answer, and returns the hub's answer.
async fn post_turn(
    address: &str,
    id: &str,
    replace: bool,
    role: &str,
    content: &str,
    sender: &str,
    thread_id: &str,
) -> Result<serde_json::Value> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("{}{id}/messages", aerie_hub::conversations::ITEM_PREFIX);
    let mut body = serde_json::json!({ "role": role, "content": content, "replace": replace });
    if !sender.trim().is_empty() {
        body["sender"] = serde_json::Value::String(sender.trim().to_owned());
    }
    if !thread_id.trim().is_empty() {
        body["thread_id"] = serde_json::Value::String(thread_id.trim().to_owned());
    }
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the turn: {e}")))?;
    let request = post_request(&target, &path, &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the stored turn: {e}")))
}

/// The first-run answers, as the window collected them.
#[derive(Clone, Debug, Default)]
pub struct SetupForm {
    /// What the installation calls itself.
    pub name: String,
    /// The owner account.
    pub owner: String,
    /// The owner's password. The desktop first run is passwordless and ignores this value; it is
    /// kept for callers that still fill the form.
    pub password: String,
    /// The model endpoint, or empty for a hub that answers no model requests.
    pub base_url: String,
    /// The key for that endpoint, or empty for a local one.
    pub api_key: String,
    /// The models it serves, comma separated, or empty when no endpoint was given.
    pub models: String,
    /// The shape the endpoint reads the reasoning effort in: `openai`, `openrouter`, or `omitted`.
    pub reasoning: String,
    /// The answer to "How do you work?" (§7.15) — `solo`, `small_team`, `release_squad`, or
    /// `custom` — or empty for Solo.
    pub profile: String,
    /// The domain pack chosen at "what kind of work do you do most?", as a built-in id, or empty
    /// for Generic.
    pub pack: String,
}

impl SetupForm {
    /// The provider object the route expects, or `None` when no endpoint was given.
    #[must_use]
    pub fn provider(&self) -> Option<serde_json::Value> {
        let base_url = self.base_url.trim();
        if base_url.is_empty() {
            return None;
        }
        // The kind and the name are the route's vocabulary. A person who types a URL is adding an
        // OpenAI-compatible endpoint; the presets that name others are a later surface, and guessing
        // `ollama` from a port would be a guess.
        let kind = "openai-compatible";
        let models: Vec<&str> = self
            .models
            .split(',')
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .collect();
        Some(serde_json::json!({
            "name": "default",
            "kind": kind,
            "reasoning": if self.reasoning.trim().is_empty() {
                "openai"
            } else {
                self.reasoning.trim()
            },
            "base_url": base_url,
            "api_key": self.api_key,
            "models": models,
        }))
    }
}

/// Reads the sentence out of a refusal, whichever shape it came in.
///
/// The hub answers in the OpenAI error shape, and a **provider** it passes a request through to
/// answers in whatever shape it likes: FastAPI says `{"detail": "Not Found"}`, nginx answers HTML.
/// Printing the body raw is how a person saw `{"detail":"Not Found"}` under their own message and
/// had nothing to act on, so the fields that carry a sentence are read by name and anything else is
/// said as the body it is, bounded.
fn reason(body: &[u8]) -> String {
    let parsed = serde_json::from_slice::<serde_json::Value>(body).ok();
    if let Some(value) = &parsed {
        for path in [
            &["error", "message"][..],
            &["detail"][..],
            &["message"][..],
            &["error"][..],
        ] {
            let mut cursor = value;
            for step in path {
                cursor = &cursor[*step];
            }
            if let Some(text) = cursor.as_str().filter(|text| !text.trim().is_empty()) {
                return text.trim().to_owned();
            }
        }
    }
    let body = std::str::from_utf8(body).unwrap_or_default().trim();
    if body.is_empty() {
        return "the request was refused with no reason".to_owned();
    }
    // A body that is not a sentence is still worth showing, bounded: an HTML error page is longer
    // than a line and the useful part is at the start.
    let cut = body
        .char_indices()
        .nth(240)
        .map_or(body.len(), |(at, _)| at);
    if cut < body.len() {
        format!("{}…", &body[..cut])
    } else {
        body.to_owned()
    }
}

/// The sentence a refusal deserves, including what to check when the failure is a 404.
///
/// A 404 from a model endpoint is almost always a base URL that is missing its prefix: the hub posts
/// to `<base>/chat/completions`, so a provider that serves `/v1/chat/completions` answers "not found"
/// to a base URL without the `/v1`. Saying that where the person sees the error is worth more than
/// the status code.
fn refusal(status: u16, body: &[u8]) -> String {
    let reason = reason(body);
    if status == 404 {
        return format!(
            "the endpoint answered 404: {reason}. A provider's base URL usually ends in /v1"
        );
    }
    // The hub also uses 403 for tool and model turn failures unrelated to credentials.
    if status == 401 {
        return format!(
            "the endpoint refused the credential ({status}): {reason}. Check the API key on Settings"
        );
    }
    format!("the request failed ({status}): {reason}")
}

/// Reads the provider this installation was set up with, ready to serve.
///
/// The credential is sealed at rest, so it is opened here with the master key and handed to the
/// hub's client. The first model of the endpoint is the one a chat request uses when it names none.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the store or the sealer cannot be read. A hub with no
/// provider is `Ok(None)`, which is a real deployment: it answers every model request by saying it
/// has none.
pub async fn installation_provider(
    store: &aerie_store::Store,
    data_dir: &Path,
) -> Result<Option<aerie_llm::Config>> {
    // The provider this installation **chose**, not the one whose name sorts first: a second
    // provider used to be saved and then ignored at the next start.
    let Some(provider) = aerie_store::providers::active(store.pool()).await? else {
        return Ok(None);
    };
    let Some(model) = provider.models.first().cloned() else {
        return Ok(None);
    };
    let sealed = aerie_store::providers::sealed_credential(store.pool(), None, &provider.name)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    // An empty credential is a real case: a local endpoint serves without a key, so the sealed
    // value is absent rather than unreadable, and only a value that exists is opened.
    let api_key = if sealed.is_empty() {
        aerie_llm::SecretKey::new("")
    } else {
        let opened = aerie_hub::secrets::sealer_for(store.pool(), data_dir)
            .await?
            .open(&sealed)?;
        aerie_llm::SecretKey::new(opened.expose())
    };
    let headers = aerie_hub::secrets::open_headers(store.pool(), data_dir, &provider.id).await?;
    let reasoning_effort =
        aerie_hub::reasoning::resolve(store.pool(), &provider.id, &model, None, false).await?;
    Ok(Some(aerie_llm::Config {
        base_url: provider.base_url.clone(),
        api_key,
        model,
        reasoning_effort,
        reasoning_dialect: aerie_hub::provider_config::client_dialect(provider.reasoning),
        tools: Vec::new(),
        headers,
    }))
}

/// Asks an endpoint which models it serves.
///
/// This is the same route the OpenAI clients use, so a key that cannot list models here is a key
/// that will not answer a chat request either. It is called while a person is filling the first-run
/// form, which is why a failure is returned as a sentence rather than logged: it is the only thing
/// the person can act on.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the base URL is not a URL, the request fails, or the
/// answer is not a model list.
/// Asks the hub which models an endpoint serves, using the stored key when none is typed.
///
/// The window cannot ask the endpoint itself: a credential is sealed and never read back, so the
/// button used to send an empty `Bearer` and answer 401 for a provider whose key was stored and
/// working. The hub can open what it stored, and this route is the one that does.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the status and the path.
pub async fn discover_models(
    address: &str,
    name: &str,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>> {
    Ok(discover_catalog(address, name, base_url, api_key)
        .await?
        .models)
}

/// One discovered chat model, with the price and capabilities the endpoint published.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct DiscoveredModelInfo {
    /// The model identifier.
    pub id: String,
    /// Input price per million tokens in millionths of a dollar, or `None` when unpublished.
    pub input_micros_per_million: Option<i64>,
    /// Output price per million tokens in millionths of a dollar, or `None` when unpublished.
    pub output_micros_per_million: Option<i64>,
    /// A discount in whole percent.
    pub discount_percent: i64,
    /// True when the endpoint marked the model free.
    pub free: bool,
    /// The capability words the endpoint marked true.
    pub capabilities: Vec<String>,
}

/// The chat models and metadata one discovery answered with.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct DiscoveredModels {
    /// The chat-capable model identifiers.
    pub models: Vec<String>,
    /// The per-model metadata, parallel to the ids but tolerant of an older hub answer.
    pub details: Vec<DiscoveredModelInfo>,
}

/// Asks the hub which chat models an endpoint serves, with their published prices and capabilities.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the status and the path.
pub async fn discover_catalog(
    address: &str,
    name: &str,
    base_url: &str,
    api_key: &str,
) -> Result<DiscoveredModels> {
    let body = serde_json::json!({
        "name": name,
        "base_url": base_url,
        "api_key": api_key,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the discovery: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::provider_config::MODELS_PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the model list: {e}")))?;
    let models = parsed["models"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|model| model.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let details = serde_json::from_value(parsed["details"].clone()).unwrap_or_default();
    Ok(DiscoveredModels { models, details })
}

/// One model provider, as the settings surface shows it.
///
/// There is no credential field, because the hub does not send one: the settings surface can say
/// whether a key is stored, and that is the whole of what a person can act on without the value
/// being on screen.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProviderInfo {
    /// The name a reference and the chat path use.
    pub name: String,
    /// What it speaks: `openai-compatible`, `ollama`, or `neuralwatt`.
    pub kind: String,
    /// The shape it reads the reasoning effort in: `openai`, `openrouter`, or `omitted`.
    pub reasoning: String,
    /// Where it answers.
    pub base_url: String,
    /// The models it may serve.
    pub models: Vec<String>,
    /// False when a person turned it off. A disabled provider keeps its row.
    pub enabled: bool,
    /// True when a credential is stored. The value itself is never read here.
    pub has_key: bool,
    /// The names of the extra headers the provider carries. No value is ever read here.
    pub headers: Vec<String>,
    /// The prices stored for this provider's models, when discovery has seen them.
    pub prices: Vec<ModelPriceInfo>,
    /// True for the one this installation answers with, so a window opening afresh can show it.
    pub active: bool,
}

/// One stored price, flattened to the units the window formats.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ModelPriceInfo {
    /// The model the price belongs to.
    pub model: String,
    /// Input price per million tokens in millionths of a dollar.
    pub input_micros_per_million: i64,
    /// Output price per million tokens in millionths of a dollar.
    pub output_micros_per_million: i64,
    /// A discount in whole percent.
    pub discount_percent: i64,
    /// True when the price row says the model costs nothing.
    pub free: bool,
}

/// Saves how one bot answers a privilege request, and returns the mode the hub stored.
///
/// The preference is the bot's, not the session's: the window shows it beside the model picker and a
/// person can change it at any time (ADR 0044, amended).
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the mode it does not know.
pub async fn save_privilege_mode(address: &str, name: &str, mode: &str) -> Result<String> {
    let body = serde_json::json!({ "name": name, "permissions": mode });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the bot: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::BOT_PERMISSIONS,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the bot answer: {e}")))?;
    let stored = parsed["bots"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["name"] == name)
                .map(|row| row["permissions"].as_str().unwrap_or("ask").to_owned())
        })
        .unwrap_or_else(|| mode.to_owned());
    Ok(stored)
}

/// Reads the installation's model providers from the hub.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the request cannot be made, or the hub refuses it.
pub async fn providers(address: &str) -> Result<Vec<ProviderInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::provider_config::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the provider answer: {e}")))?;
    Ok(providers_in(&parsed))
}

/// One waiting project-fit question, as the card draws it.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProjectFitQuestion {
    /// The decision identifier the answer names.
    pub id: String,
    /// The project the request named.
    pub project: String,
    /// The signal that raised the question: `category`, `budget`, or `account`.
    pub signal: String,
    /// The category the request stated.
    pub category: String,
    /// Why it does not fit.
    pub reason: String,
    /// The projects that declare the category.
    pub alternatives: Vec<String>,
    /// When the question stops waiting.
    pub expires_at: Option<i64>,
}

/// Reads the waiting project-fit questions.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn project_fit_pending(address: &str) -> Result<Vec<ProjectFitQuestion>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, "/project-fit", &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the project-fit answer: {e}")))?;
    Ok(serde_json::from_value(parsed["pending"].clone()).unwrap_or_default())
}

/// Answers one project-fit question.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the sentence it gave.
pub async fn answer_project_fit(
    address: &str,
    id: &str,
    action: &str,
    project: &str,
) -> Result<()> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "id": id, "action": action, "project": project });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the answer: {e}")))?;
    let request = post_request(&target, "/project-fit", &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(())
}

/// One provider preset the wizard and the form offer. A preset fills the form and writes nothing.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderPreset {
    /// The name the button shows.
    pub name: String,
    /// The base URL the client appends to.
    pub base_url: String,
    /// Whether a remote endpoint needs a credential.
    pub needs_key: bool,
}

/// One model role, with empty provider and model when the person has not chosen one.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct RoleInfo {
    /// `planner`, `worker`, or `utility`.
    pub role: String,
    /// The provider name, or empty when the role is unset (the hub answers `null`).
    pub provider: Option<String>,
    /// The model, or empty when the role is unset.
    pub model: Option<String>,
}

/// Reads the provider presets and model roles from the provider page.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn provider_meta(
    address: &str,
) -> Result<(Vec<ProviderPreset>, Vec<RoleInfo>, Option<String>)> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::provider_config::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the provider answer: {e}")))?;
    let presets = serde_json::from_value(parsed["presets"].clone()).unwrap_or_default();
    let roles = serde_json::from_value(parsed["roles"].clone()).unwrap_or_default();
    let max_latency = parsed["requirement"]["max_latency"]
        .as_str()
        .map(str::to_owned);
    Ok((presets, roles, max_latency))
}

/// Changes the installation's latency ceiling; empty means any latency is allowed.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn set_latency(address: &str, max_latency: &str) -> Result<()> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "max_latency": max_latency });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the latency limit: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::provider_config::REQUIREMENT_PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(())
}

/// Sets or clears one model role. Empty provider and model clear it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn set_role(address: &str, role: &str, provider: &str, model: &str) -> Result<()> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = serde_json::json!({ "role": role, "provider": provider, "model": model });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the role: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::provider_config::ROLES_PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(())
}

/// One installed or shippable domain pack, as the panel draws it.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct PackInfo {
    /// The installed row's identifier, or the built-in pack's identifier for a shippable one.
    pub id: String,
    /// The pack's own identifier.
    pub pack_id: String,
    /// The display name.
    pub name: String,
    /// The exact version.
    pub version: String,
    /// `proposed`, `approved`, or `revoked` for an installed row.
    pub state: String,
    /// True when an installed row is enabled.
    pub enabled: bool,
    /// True for a shipped pack that has a row already.
    pub installed: bool,
}

/// What this build ships and what is installed.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Packs {
    /// The installed rows.
    pub packs: Vec<PackInfo>,
    /// Every pack this build ships, with whether it is installed.
    pub built_in: Vec<PackInfo>,
}

/// Reads the packs, installed and shippable.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn packs(address: &str) -> Result<Packs> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::packs::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the pack answer: {e}")))
}

/// One pack action, returning the list as it stands after it.
///
/// `action` is `install`, `approve`, `enable`, `disable`, or `remove`; `id` is the built-in pack's
/// identifier for an install and the installed row's identifier for the rest.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the sentence it gave.
pub async fn pack_action(address: &str, action: &str, id: &str) -> Result<Packs> {
    let target = aerie_hub::http::Target::parse(address)?;
    let body = if action == "install" {
        serde_json::json!({ "action": action, "pack": id })
    } else {
        serde_json::json!({ "action": action, "id": id })
    };
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the pack action: {e}")))?;
    let request = post_request(
        &target,
        aerie_hub::packs::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    // The action answers with the rows; a refusal is a sentence in the usual error shape.
    packs(address).await
}

/// The providers one answer holds.
///
/// A field that is absent is the empty value rather than an error: the surface draws what the hub
/// sent, and a row with no model list is a row a person can still see and correct.
fn providers_in(body: &serde_json::Value) -> Vec<ProviderInfo> {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
    body["providers"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| ProviderInfo {
                    name: text(&row["name"]),
                    kind: text(&row["kind"]),
                    reasoning: text(&row["reasoning"]),
                    base_url: text(&row["base_url"]),
                    models: row["models"]
                        .as_array()
                        .map(|models| {
                            models
                                .iter()
                                .filter_map(|model| model.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    enabled: row["enabled"].as_bool().unwrap_or(false),
                    has_key: row["has_key"].as_bool().unwrap_or(false),
                    headers: row["headers"]
                        .as_array()
                        .map(|names| {
                            names
                                .iter()
                                .filter_map(|name| name.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    prices: row["prices"]
                        .as_array()
                        .map(|prices| {
                            prices
                                .iter()
                                .filter_map(|price| {
                                    Some(ModelPriceInfo {
                                        model: price["model"].as_str()?.to_owned(),
                                        input_micros_per_million: price["input_micros_per_million"]
                                            .as_i64()?,
                                        output_micros_per_million:
                                            price["output_micros_per_million"].as_i64()?,
                                        discount_percent: price["discount_percent"]
                                            .as_i64()
                                            .unwrap_or(0),
                                        free: price["free"].as_bool().unwrap_or(false),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    active: row["active"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Saves one provider, and returns what the hub now holds.
///
/// The key is empty for "keep the one that is stored", which is what lets a person correct the
/// endpoint without having the key in front of them. The hub seals it before the row is written;
/// nothing here ever reads it back.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the request cannot be made, or
/// the hub refuses the provider.
#[allow(clippy::too_many_arguments)]
pub async fn save_provider(
    address: &str,
    name: &str,
    reasoning: &str,
    base_url: &str,
    models: &str,
    api_key: &str,
    enabled: bool,
    headers: &str,
) -> Result<Vec<ProviderInfo>> {
    let models: Vec<&str> = models
        .split(',')
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .collect();
    // `Name: value` per line. A line without a colon is refused here rather than sent as a header
    // with an odd name, because the person is looking at the field that has the typo.
    let mut parsed = serde_json::Map::new();
    for line in headers.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(aerie_core::AerieError::Invalid(format!(
                "{line:?} is not a header: write Name: value"
            )));
        };
        if name.trim().is_empty() {
            return Err(aerie_core::AerieError::Invalid(
                "a header needs a name before the colon".to_owned(),
            ));
        }
        parsed.insert(
            name.trim().to_owned(),
            serde_json::Value::String(value.trim().to_owned()),
        );
    }
    let body = serde_json::json!({
        "name": name,
        "reasoning": reasoning,
        "base_url": base_url,
        "models": models,
        "api_key": api_key,
        "enabled": enabled,
        "headers": parsed,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the provider: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::provider_config::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the provider answer: {e}")))?;
    Ok(providers_in(&parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attach::Attachment;

    fn user(text: &str) -> ChatMessage {
        ChatMessage {
            role: "user",
            content: text.to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }
    }

    fn file(name: &str, text: &str) -> Attachment {
        Attachment {
            png: None,
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn image_turn_keeps_text_and_only_adds_image_to_last_question() {
        let mut photo = file("shot.png", "");
        photo.png = Some(std::sync::Arc::new(vec![1, 2, 3]));
        let body = chat_payload(&[user("before"), user("inspect")], &[photo], Some("vision"));
        assert_eq!(body["messages"][0]["content"], "before");
        assert_eq!(body["messages"][1]["content"][0]["text"], "inspect");
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );
        assert!(!supports_vision(&ModelFit::default(), "unknown"));
    }

    #[test]
    fn a_file_key_is_readable_only_by_this_account_and_is_made_once() {
        // The fallback the platform store now has: when the session bus refuses the write between the
        // probe and the enrolment, the first run still happens, with the key in a file nobody else can
        // read. The mode is the property that matters, not the call succeeding.
        let dir = std::env::temp_dir().join(format!("aerie-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join("master.key");
        create_file(&path).expect("the first key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path)
                .expect("the key")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the key is readable by this account only"
            );
        }
        let first = std::fs::read(&path).expect("the key bytes");
        // A second call is the existing key, not a new one: a key that changed under a store of
        // sealed values would make every one of them unreadable.
        create_file(&path).expect("the same key");
        assert_eq!(std::fs::read(&path).expect("the key bytes"), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_action_is_drawn_as_the_line_a_person_decides_about() {
        // A model's arguments are a JSON object, and showing that object would be asking somebody to
        // approve a document rather than a command. A command is its argv, a file is its path, and
        // anything else is honestly shown as the shape nobody translated.
        assert_eq!(
            action_line(&serde_json::json!({"argv": ["git", "push", "origin", "main"]})),
            "git push origin main"
        );
        assert_eq!(
            action_line(&serde_json::json!({"path": "src/main.rs"})),
            "src/main.rs"
        );
        assert_eq!(action_line(&serde_json::json!(null)), "");
        assert_eq!(
            action_line(&serde_json::json!({"host": "example.com"})),
            "{\"host\":\"example.com\"}"
        );
        // An argv with a non-string in it keeps only the words: a number or an object in an argv is
        // not something a shell would run, and drawing it would be a command nobody typed.
        assert_eq!(
            action_line(&serde_json::json!({"argv": ["echo", 1, "hi"]})),
            "echo hi"
        );
    }

    #[test]
    fn a_stored_message_keeps_its_timestamp_or_reports_no_time() {
        let stamped: StoredMessage = serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": "ready",
            "sender": "Reviewer",
            "thread_id": "t-1",
            "created_at": 1700000000,
        }))
        .expect("a stored message");
        assert_eq!(stamped.created_at, 1_700_000_000);
        assert_eq!(stamped.sender, "Reviewer");
        assert_eq!(stamped.thread_id, "t-1");

        let old: StoredMessage = serde_json::from_value(serde_json::json!({
            "role": "user",
            "content": "old row",
        }))
        .expect("an old stored message");
        assert_eq!(old.created_at, 0, "a missing timestamp is not invented");
    }

    #[test]
    fn a_message_row_reads_the_hubs_delivery_and_read_state() {
        let unread = message_info(&serde_json::json!({
            "message_id": "m-1",
            "thread_id": "t-1",
            "from": "Aerie",
            "to": "human",
            "kind": "request",
            "priority": "normal",
            "origin": "bot",
            "body": "hello",
            "reply_to": "m-0",
            "via": "Supervisor",
            "visibility": "private",
            "created_at": 10,
            "delivered_at": null,
            "read_at": null,
        }));
        assert_eq!(unread.delivered_at, 0);
        assert_eq!(unread.read_at, 0);
        assert_eq!(unread.reply_to, "m-0");
        assert_eq!(unread.via, "Supervisor");
        assert_eq!(unread.visibility, "private");
        assert_eq!(unread.state(), "waiting");
        assert!(unread.is_unread_for_person());
        assert!(!unread.is_undelivered_for("Aerie"));

        let delivered = message_info(&serde_json::json!({
            "message_id": "m-2",
            "thread_id": "t-1",
            "from": "human",
            "to": "Aerie",
            "kind": "relay",
            "priority": "normal",
            "origin": "human",
            "body": "hi",
            "created_at": 20,
            "delivered_at": 25,
            "read_at": 26,
        }));
        assert_eq!(delivered.delivered_at, 25);
        assert_eq!(delivered.read_at, 26);
        assert_eq!(delivered.state(), "read");
        assert!(!delivered.is_unread_for_person());
        assert!(!delivered.is_undelivered_for("Aerie"));
    }

    #[test]
    fn a_conversation_with_no_files_is_unchanged() {
        let messages = vec![user("hello")];
        assert_eq!(compose(&messages, &[]), messages);
    }

    #[test]
    fn a_file_goes_into_the_last_users_message_with_its_name_and_not_its_path() {
        let messages = vec![
            ChatMessage {
                role: "assistant",
                content: "earlier".to_owned(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 0,
            },
            user("what does this do?"),
        ];
        let composed = compose(&messages, &[file("notes.md", "# Title\n")]);
        assert_eq!(composed.len(), 2);
        assert_eq!(
            composed[0].content, "earlier",
            "an earlier turn is untouched"
        );
        let content = &composed[1].content;
        assert!(content.contains("<<<FILE notes.md>>>"), "{content}");
        assert!(content.contains("# Title"), "{content}");
        assert!(
            content.ends_with("what does this do?"),
            "the question is still the last thing said: {content}"
        );
        assert!(!content.contains("/home/"), "{content}");
    }

    #[test]
    fn two_files_are_each_marked_and_a_code_fence_in_one_does_not_end_another() {
        let messages = vec![user("compare")];
        let composed = compose(
            &messages,
            &[
                file("a.rs", "```\nfn main() {}\n```"),
                file("b.rs", "fn other() {}"),
            ],
        );
        let content = &composed[0].content;
        assert!(content.contains("2 files"), "{content}");
        assert_eq!(content.matches("<<<END").count(), 2, "{content}");
        assert!(content.contains("<<<END a.rs>>>"), "{content}");
        assert!(content.contains("<<<END b.rs>>>"), "{content}");
    }

    #[test]
    fn a_groups_answer_keeps_each_group_and_its_member_names() {
        // The route nests members as `{id, name}` rows. The window changes a group by name, so the
        // names are the part that must survive; a member with no name is not drawn rather than drawn
        // as an empty button.
        let answer = serde_json::json!({
            "squad": "squad-1",
            "action": "add-member",
            "groups": [
                {
                    "id": "group-1",
                    "squad_id": "squad-1",
                    "name": "reviewers",
                    "created_at": 1,
                    "members": [
                        {"id": "bot-1", "name": "Verifier One"},
                        {"id": "bot-2", "name": "Builder"},
                        {"id": "bot-3"}
                    ]
                },
                {
                    "id": "group-2",
                    "squad_id": "squad-1",
                    "name": "empty",
                    "members": []
                }
            ]
        });
        let groups = groups_in(&answer);
        assert_eq!(groups.squad, "squad-1");
        assert_eq!(groups.action, "add-member");
        assert_eq!(groups.groups.len(), 2);
        assert_eq!(groups.groups[0].name, "reviewers");
        assert_eq!(groups.groups[0].members, ["Verifier One", "Builder"]);
        assert!(groups.groups[1].members.is_empty());
    }

    #[test]
    fn a_groups_answer_with_no_groups_is_empty_and_not_a_failure() {
        let groups = groups_in(&serde_json::json!({"squad": "s", "groups": []}));
        assert!(groups.groups.is_empty());
        assert_eq!(groups.action, "");
    }

    #[test]
    fn a_group_change_names_the_action_squad_group_and_bot() {
        let body = group_action_body("squad-1", "add-member", "reviewers", "Verifier One");
        assert_eq!(body["action"], "add-member");
        assert_eq!(body["squad"], "squad-1");
        assert_eq!(body["name"], "reviewers");
        assert_eq!(body["bot"], "Verifier One");
    }
}

/// One bot, as the window's left column shows it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BotInfo {
    /// The identifier.
    pub id: String,
    /// The name a person sees and a conversation names.
    pub name: String,
    /// The model it asks for, or empty for the router's choice.
    pub model: String,
    /// What it was told to be.
    pub instructions: String,
    /// False when it is turned off.
    pub enabled: bool,
    /// `ask` or `full`: how it answers a privilege request (ADR 0044).
    pub permissions: String,
    /// `asleep`, `starting`, `awake`, or `stopped`: its container's lifecycle (ADR 0045).
    pub computer: String,
    /// The container image its work runs in; empty for the machine's default. The default is a
    /// container, never the host.
    pub image: String,
    /// The body of its icon, `#rrggbb`, or empty for the installation's default.
    pub color: String,
    /// The directory it works in, as a name inside the installation's workspace root; empty for the
    /// default.
    pub workspace: String,
    /// Where that is on this machine, as the hub resolves it. Empty when the hub has no data
    /// directory to resolve against.
    pub workspace_path: String,
    /// What its container may reach: `off`, `allowlist`, or `on`.
    pub network: String,
    /// The hosts an allowlist names.
    pub network_hosts: String,
    /// The role a usage profile gave it (§7.15), or empty. A label: it decides nothing.
    pub role: String,
}

impl BotInfo {
    /// True when this bot answers its own privilege requests.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.permissions == "full"
    }
}

/// One squad a person can pick, as `/squad` names it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SquadName {
    /// The identifier that `?squad=` carries and a change names.
    pub id: String,
    /// The name a person gave it.
    pub name: String,
}

/// One bot in a squad, with the role it carries there and whether it supervises the squad.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SquadMember {
    /// The identifier.
    pub id: String,
    /// The name a person reads.
    pub name: String,
    /// Its §7.15 role, or empty. A label: it decides nothing.
    pub role: String,
    /// Whether it is the squad's supervisor.
    pub supervisor: bool,
}

/// The members of the selected squad, and the squads a person can pick.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SquadInfo {
    /// Whether the profile lets the window draw it.
    pub on: bool,
    /// The selected squad's identifier, or empty when there is no squad.
    pub id: String,
    /// The selected squad's name, or empty.
    pub name: String,
    /// Every squad, in creation order.
    pub squads: Vec<SquadName>,
    /// The selected squad's bots.
    pub members: Vec<SquadMember>,
    /// The roles §7.15 names, for the role control.
    pub roles: Vec<String>,
    /// What the hub says about the surface — a hidden squad's sentence, or an empty one's.
    pub message: String,
}

/// Reads the selected squad's members.
///
/// An empty identifier asks for the installation's first squad, which is what the window draws
/// before anybody picks one.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn squad(address: &str, id: &str) -> Result<SquadInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if id.is_empty() {
        aerie_hub::squad::PATH.to_owned()
    } else {
        format!(
            "{}?squad={}",
            aerie_hub::squad::PATH,
            id.replace(' ', "%20")
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the squad: {e}")))?;
    Ok(squad_in(&parsed))
}

/// Reports one membership action and returns the squad as it now stands.
///
/// The action is `join`, `role`, `supervisor`, or `remove`; the hub's refusal is its own sentence.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn save_squad(
    address: &str,
    id: &str,
    action: &str,
    bot: &str,
    role: &str,
) -> Result<SquadInfo> {
    let mut body = serde_json::json!({
        "action": action,
        "bot": bot,
        "squad": id,
    });
    if !role.is_empty() {
        body["role"] = serde_json::Value::String(role.to_owned());
    }
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the squad action: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::squad::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the squad answer: {e}")))?;
    Ok(squad_in(&parsed))
}

/// Creates and names a squad, and returns the squad list with the new one selected.
///
/// The hub's cap and its duplicate-name refusal are its own sentences.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn create_squad(address: &str, name: &str) -> Result<SquadInfo> {
    let body = serde_json::json!({"action": "create", "name": name});
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the squad action: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::squad::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the squad answer: {e}")))?;
    Ok(squad_in(&parsed))
}

/// Defines a custom role name and returns the squad as it now stands.
///
/// The hub's validation, reserved-name, and duplicate sentences are its own.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn create_squad_role(address: &str, id: &str, name: &str) -> Result<SquadInfo> {
    let mut body = serde_json::json!({"action": "role-create", "name": name});
    if !id.is_empty() {
        body["squad"] = serde_json::Value::String(id.to_owned());
    }
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the squad action: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::squad::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the squad answer: {e}")))?;
    Ok(squad_in(&parsed))
}

/// One squad out of the hub's answer.
fn squad_in(value: &serde_json::Value) -> SquadInfo {
    SquadInfo {
        on: value["on"].as_bool().unwrap_or(false),
        id: value["squad"]["id"].as_str().unwrap_or_default().to_owned(),
        name: value["squad"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        squads: value["squads"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| SquadName {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        members: value["members"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| SquadMember {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                        role: row["role"].as_str().unwrap_or_default().to_owned(),
                        supervisor: row["supervisor"].as_bool().unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        roles: value["roles"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|role| role.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        message: value["message"].as_str().unwrap_or_default().to_owned(),
    }
}

/// One named set of bots a message can address with `to_group`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MessageGroup {
    /// The group's identifier.
    pub id: String,
    /// The name `send_message` uses for `to_group`.
    pub name: String,
    /// The names of the bots in it, in the order the hub listed them.
    pub members: Vec<String>,
}

/// A squad's groups as `/groups` answers them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MessageGroups {
    /// The squad the answer is about.
    pub squad: String,
    /// The action that produced this answer, or empty for a list.
    pub action: String,
    /// Every group in that squad, in creation order.
    pub groups: Vec<MessageGroup>,
}

/// Reads the selected squad's message groups.
///
/// An empty squad asks for the installation's default squad, which is the same answer `send_message`
/// gets when a bot names none.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn message_groups(address: &str, squad: &str) -> Result<MessageGroups> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if squad.trim().is_empty() {
        aerie_hub::workspace::GROUPS.to_owned()
    } else {
        format!(
            "{}?squad={}",
            aerie_hub::workspace::GROUPS,
            encode_query(squad)
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the groups answer: {e}")))?;
    Ok(groups_in(&parsed))
}

/// Creates a group, changes its members, or removes it, and returns the list as it now stands.
///
/// `action` is `create`, `add-member`, `remove-member`, or `remove`; `name` names the group and
/// `bot` names the member to add or remove. The hub's refusal is its own sentence.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn change_message_group(
    address: &str,
    squad: &str,
    action: &str,
    name: &str,
    bot: &str,
) -> Result<MessageGroups> {
    let body = group_action_body(squad, action, name, bot);
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the group action: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::GROUPS,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the group answer: {e}")))?;
    Ok(groups_in(&parsed))
}

/// The body one group change sends.
fn group_action_body(squad: &str, action: &str, name: &str, bot: &str) -> serde_json::Value {
    serde_json::json!({
        "action": action,
        "squad": squad,
        "name": name,
        "bot": bot,
    })
}

/// One `/groups` answer, with absent fields as empty values rather than errors.
///
/// The route's member rows carry an identifier and a name; a group is drawn and changed by name, so
/// only the names are kept.
fn groups_in(value: &serde_json::Value) -> MessageGroups {
    MessageGroups {
        squad: value["squad"].as_str().unwrap_or_default().to_owned(),
        action: value["action"].as_str().unwrap_or_default().to_owned(),
        groups: value["groups"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| MessageGroup {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                        members: row["members"]
                            .as_array()
                            .map(|members| {
                                members
                                    .iter()
                                    .filter_map(|member| member["name"].as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// One lab resource, as `/lab` names it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LabResource {
    /// The identifier.
    pub id: String,
    /// `build_server`, `test_vm`, `appliance`, `network_unit`, or `shared_directory`.
    pub kind: String,
    /// The handle every lab command uses.
    pub name: String,
    /// The comma-separated labels.
    pub labels: String,
    /// The person answerable for it.
    pub owner: String,
    /// How to reach it.
    pub access_path: String,
    /// The value a person recorded. Nothing restores it.
    pub snapshot_baseline: String,
    /// The hash a person typed.
    pub config_hash: String,
    /// `ready`, `maintenance`, or `retired`.
    pub status: String,
    /// The enrolled machine this resource is, or empty.
    pub machine: String,
    /// The name of the vault entry, never a value.
    pub secret: String,
    /// Whether a lock on this resource refuses a dispatched job.
    pub enforced: bool,
    /// Whether a gateway adapter can act on this resource, and which one.
    pub gateway: LabGateway,
    /// `unlocked`, `held`, or `stale`.
    pub lock: String,
    /// Who holds the lock, or who left it.
    pub lock_owner: String,
    /// When the lock ends, or when it ended.
    pub lock_until: i64,
}

/// The gateway status of one lab resource.
///
/// This is a status, not a hidden credential: `configured` is false in this build, and `detail`
/// carries the hub's sentence ("no gateway adapter configured"). The window draws it so a person
/// does not read an access path and assume a snapshot or restore can be executed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LabGateway {
    /// Whether an adapter is configured. False in this build.
    pub configured: bool,
    /// The adapter kind, or `none`.
    pub adapter: String,
    /// The hub's own sentence about the adapter.
    pub detail: String,
}

/// The lab the window draws, and what the hub says about it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LabInfo {
    /// Whether the profile lets the window draw it.
    pub on: bool,
    /// Whether the profile hides it.
    pub hidden: bool,
    /// Every resource, in kind order.
    pub resources: Vec<LabResource>,
    /// The evidence of the resource the read named, if it named one.
    pub evidence: Vec<LabEvidence>,
    /// The name of the resource whose snapshots this answer describes, or empty.
    ///
    /// The route filters snapshots by `?resource=`, so the client keeps the name it asked for: an
    /// empty list is then "this resource has no records", not "nobody was selected".
    pub snapshot_resource: String,
    /// The recorded snapshots of [`Self::snapshot_resource`].
    ///
    /// `None` means the hub's answer did not carry a `snapshots` array at all. That is different
    /// from `Some([])`, which means the resource has recorded none; the panel says which it is.
    pub snapshots: Option<Vec<LabSnapshot>>,
    /// What the hub says — a hidden lab's sentence, or an empty one's.
    pub message: String,
}

/// One piece of test evidence, as `/lab` names it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LabEvidence {
    /// The machine the command ran on.
    pub machine: String,
    /// The command.
    pub command: String,
    /// Who ran it.
    pub operator: String,
    /// The verified artefact that holds the output.
    pub artefact: String,
    /// When it was recorded.
    pub at: i64,
}

/// One recorded snapshot, as `/lab` names it.
///
/// This is a record a person wrote down, not a VM image: `restore` moves the baseline marker and
/// calls no hypervisor.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LabSnapshot {
    /// The label that names the record.
    pub label: String,
    /// The hash the operator recorded.
    pub hash: String,
    /// Who recorded it.
    pub operator: String,
    /// When it was recorded.
    pub recorded_at: i64,
    /// Whether this record is the resource's current baseline.
    pub baseline: bool,
    /// When it became the baseline, or `0` when it is not one.
    pub baseline_at: i64,
}

/// Reads the lab, and the evidence of one resource when a name is given.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn lab(address: &str, resource: &str) -> Result<LabInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if resource.is_empty() {
        aerie_hub::lab::PATH.to_owned()
    } else {
        format!(
            "{}?resource={}",
            aerie_hub::lab::PATH,
            resource.replace(' ', "%20")
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the lab: {e}")))?;
    let mut lab = lab_in(&parsed);
    lab.snapshot_resource = resource.trim().to_owned();
    Ok(lab)
}

/// Reports one lab action and returns the lab as it now stands.
///
/// The action is `add`, `lock`, `unlock`, or `evidence`; the hub's refusal is its own sentence.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn save_lab(address: &str, body: serde_json::Value) -> Result<LabInfo> {
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the lab action: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::lab::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the lab answer: {e}")))?;
    Ok(lab_in(&parsed))
}

/// The lab out of the hub's answer.
fn lab_in(value: &serde_json::Value) -> LabInfo {
    LabInfo {
        on: value["on"].as_bool().unwrap_or(false),
        hidden: value["hidden"].as_bool().unwrap_or(false),
        resources: value["resources"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| LabResource {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                        labels: row["labels"].as_str().unwrap_or_default().to_owned(),
                        owner: row["owner"].as_str().unwrap_or_default().to_owned(),
                        access_path: row["access_path"].as_str().unwrap_or_default().to_owned(),
                        snapshot_baseline: row["snapshot_baseline"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        config_hash: row["config_hash"].as_str().unwrap_or_default().to_owned(),
                        status: row["status"].as_str().unwrap_or_default().to_owned(),
                        machine: row["machine"].as_str().unwrap_or_default().to_owned(),
                        secret: row["secret"].as_str().unwrap_or_default().to_owned(),
                        enforced: row["enforced"].as_bool().unwrap_or(false),
                        gateway: LabGateway {
                            configured: row["gateway"]["configured"].as_bool().unwrap_or(false),
                            adapter: row["gateway"]["adapter"]
                                .as_str()
                                .unwrap_or("none")
                                .to_owned(),
                            detail: row["gateway"]["detail"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                        },
                        lock: row["lock"]["state"].as_str().unwrap_or_default().to_owned(),
                        lock_owner: row["lock"]["owner"].as_str().unwrap_or_default().to_owned(),
                        lock_until: row["lock"]["until"].as_i64().unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        evidence: value["evidence"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| LabEvidence {
                        machine: row["machine"].as_str().unwrap_or_default().to_owned(),
                        command: row["command"].as_str().unwrap_or_default().to_owned(),
                        operator: row["operator"].as_str().unwrap_or_default().to_owned(),
                        artefact: row["artefact"].as_str().unwrap_or_default().to_owned(),
                        at: row["at"].as_i64().unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        // Absent is not empty: a route from before the records existed says nothing about
        // snapshots, and the panel must not draw that as "none recorded".
        snapshot_resource: String::new(),
        snapshots: value
            .get("snapshots")
            .and_then(|rows| rows.as_array())
            .map(|rows| {
                rows.iter()
                    .map(|row| LabSnapshot {
                        label: row["label"].as_str().unwrap_or_default().to_owned(),
                        hash: row["hash"].as_str().unwrap_or_default().to_owned(),
                        operator: row["operator"].as_str().unwrap_or_default().to_owned(),
                        recorded_at: row["recorded_at"].as_i64().unwrap_or(0),
                        baseline: row["baseline"].as_bool().unwrap_or(false),
                        baseline_at: row["baseline_at"].as_i64().unwrap_or(0),
                    })
                    .collect()
            }),
        message: value["message"].as_str().unwrap_or_default().to_owned(),
    }
}

/// One secret in a vault, without its value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VaultEntry {
    /// Which vault: `bot`, `team`, or `hub`.
    pub scope: String,
    /// The name a person asks for it by.
    pub name: String,
    /// What it is for.
    pub description: String,
}

/// One schedule, as the right column draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScheduleInfo {
    /// The handle a change names it by.
    pub name: String,
    /// The bot whose work it is.
    pub bot: String,
    /// When it fires, in words.
    pub when: String,
    /// `active` or `paused`.
    pub state: String,
    /// When it is next due.
    pub next_run_at: i64,
}

impl ScheduleInfo {
    /// True when it will fire.
    #[must_use]
    pub fn active(&self) -> bool {
        self.state == "active"
    }
}

/// Sets the directory one bot works in, and returns the bots as they now stand.
///
/// The workspace is a name inside the installation's workspace root. The hub refuses a name that
/// leaves it, and creates the directory when it accepts one, so an accepted answer is a directory a
/// bot can work in rather than a plan.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, in the hub's own words.
pub async fn set_bot_workspace(address: &str, name: &str, workspace: &str) -> Result<Vec<BotInfo>> {
    let body = serde_json::json!({ "name": name, "workspace": workspace });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the workspace: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::BOT_WORKSPACE,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    bots(address).await
}

/// Sets the container image one bot's work runs in, and returns the bots as they now stand.
///
/// The image is not a lifecycle change: it is saved without starting a container and with no machine
/// enrolled, because it is what the Customize panel edits. Empty asks for the machine's **default**
/// image, which is still a container — the one thing it never means is the host.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, in the hub's own words.
pub async fn set_bot_image(address: &str, name: &str, image: &str) -> Result<Vec<BotInfo>> {
    let body = serde_json::json!({ "name": name, "action": "image", "image": image });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the image: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::COMPUTER,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    bots(address).await
}

/// Sets the body colour of one bot's icon, and returns the bots as they now stand.
///
/// The colour is a preference the hub validates: `#rrggbb`, or empty for the installation's default.
/// It changes what the window draws and nothing about what the bot may do.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the colour.
pub async fn set_bot_appearance(address: &str, name: &str, color: &str) -> Result<Vec<BotInfo>> {
    let body = serde_json::json!({ "name": name, "color": color });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the colour: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::APPEARANCE,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    bots(address).await
}

/// The window preferences that outlive one launch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UiPreferences {
    /// `Some(true)` or `Some(false)` when the person chose, `None` to follow the platform.
    pub reduced_motion: Option<bool>,
    /// The last Settings goal group, from 0 to 4.
    pub settings_section: i64,
}

fn ui_preferences_of(parsed: &serde_json::Value) -> UiPreferences {
    UiPreferences {
        reduced_motion: parsed["reduced_motion"].as_bool(),
        settings_section: parsed["settings_section"].as_i64().unwrap_or(0).clamp(0, 4),
    }
}

/// Reads the window's stored preferences.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn ui_preferences(address: &str) -> Result<UiPreferences> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::workspace::UI_PREFERENCES, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the preferences answer: {e}")))?;
    Ok(ui_preferences_of(&parsed))
}

/// Saves one window preference and returns what the hub now holds.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn save_ui_preferences(
    address: &str,
    reduced_motion: Option<bool>,
    settings_section: Option<i64>,
) -> Result<UiPreferences> {
    let mut body = serde_json::Map::new();
    if let Some(reduced) = reduced_motion {
        body.insert("reduced_motion".into(), serde_json::Value::Bool(reduced));
    }
    if let Some(section) = settings_section {
        body.insert("settings_section".into(), serde_json::Value::from(section));
    }
    let bytes = serde_json::to_vec(&serde_json::Value::Object(body))
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the preferences: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::UI_PREFERENCES,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the preferences answer: {e}")))?;
    Ok(ui_preferences_of(&parsed))
}

/// One grant that stands: what it allows, and how long it lasts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GrantInfo {
    /// The grant's identifier, which is what a revocation sends.
    pub id: String,
    /// The bot it belongs to.
    pub subject: String,
    /// The tool it covers.
    pub tool: String,
    /// The action, as the card drew it.
    pub action: String,
    /// `always`, or `session` for a grant that lives until the hub stops.
    pub scope: String,
}

/// Sets one bot's network policy, and returns the bots as they now stand.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, in its own words.
pub async fn set_bot_network(
    address: &str,
    name: &str,
    network: &str,
    hosts: &str,
) -> Result<Vec<BotInfo>> {
    let body = serde_json::json!({ "name": name, "network": network, "hosts": hosts });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the network policy: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::BOT_NETWORK,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    bots(address).await
}

/// Reads the grants that stand.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn grants(address: &str) -> Result<Vec<GrantInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::privileges::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(grant_rows(&answer.body))
}

/// Revokes one standing grant, and returns the grants that still stand.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the reason.
pub async fn revoke_grant(address: &str, id: &str) -> Result<Vec<GrantInfo>> {
    let body = serde_json::json!({ "id": id });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the revocation: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::privileges::REVOKE_PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(grant_rows(&answer.body))
}

/// Reads the standing grants out of a privileges answer.
fn grant_rows(body: &[u8]) -> Vec<GrantInfo> {
    let parsed: serde_json::Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    parsed["standing"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| GrantInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    subject: row["subject"].as_str().unwrap_or_default().to_owned(),
                    tool: row["tool"].as_str().unwrap_or_default().to_owned(),
                    action: action_line(&row["action"]),
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One call waiting for a person's answer./// One call waiting for a person's answer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PrivilegeInfo {
    /// The request's identifier, which is the only thing an answer sends.
    pub id: String,
    /// The bot that asked.
    pub subject: String,
    /// The tool it wants to run.
    pub tool: String,
    /// The action as the card shows it: a command's argv as one line, a path as a path.
    pub action: String,
    /// `once`, `session`, or `always`: what kind of grant the row is.
    pub scope: String,
}

/// Reads the privilege requests waiting and the grants that stand.
///
/// The card is drawn from this and never from a message: a row exists because the hub held a call, so
/// nothing a model says can raise a card.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn privileges(address: &str) -> Result<Vec<PrivilegeInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::privileges::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    Ok(privilege_rows(&answer.body))
}

/// Answers one request, and returns the requests still waiting.
///
/// `answer` is `allow-once`, `allow-session`, `allow-always`, or `refuse`.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the reason.
pub async fn decide_privilege(address: &str, id: &str, answer: &str) -> Result<Vec<PrivilegeInfo>> {
    let body = serde_json::json!({ "id": id, "answer": answer });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the answer: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::privileges::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let reply =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if reply.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&reply.body)));
    }
    Ok(privilege_rows(&reply.body))
}

/// Reads the waiting requests out of a privileges answer.
fn privilege_rows(body: &[u8]) -> Vec<PrivilegeInfo> {
    let parsed: serde_json::Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    parsed["pending"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| PrivilegeInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    subject: row["subject"].as_str().unwrap_or_default().to_owned(),
                    tool: row["tool"].as_str().unwrap_or_default().to_owned(),
                    // The action is sent as the JSON the hub recorded. A command's argv is drawn as
                    // one line, because that is what a person is deciding about.
                    action: action_line(&row["action"]),
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Draws an action as the one line a person reads.
///
/// A model's arguments are a JSON object, and showing that object would be asking somebody to approve
/// a document rather than a command. So an `argv` is joined, a `path` is drawn as it is, and anything
/// else falls back to the compact JSON — which is at least honest about being a shape nobody
/// translated.
#[must_use]
pub fn action_line(action: &serde_json::Value) -> String {
    if let Some(argv) = action["argv"].as_array() {
        let words: Vec<&str> = argv.iter().filter_map(serde_json::Value::as_str).collect();
        if !words.is_empty() {
            return words.join(" ");
        }
    }
    if let Some(path) = action["path"].as_str() {
        return path.to_owned();
    }
    if action.is_null() {
        return String::new();
    }
    action.to_string()
}

/// One tool call the assistant made, as the transcript draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CallInfo {
    /// The tool's name.
    pub tool: String,
    /// The action, as the card would have drawn it.
    pub action: String,
    /// `allowed` or `refused`.
    pub decision: String,
}

/// One reply: what the assistant said, and what it did on the way.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reply {
    /// The words, which may be empty when the turn only acted.
    pub content: String,
    /// The calls, in order.
    pub calls: Vec<CallInfo>,
    /// The access request this reply is waiting on, when the turn paused for a missing grant.
    pub collaboration: Option<CollaborationWait>,
}

/// The access request a paused turn waits on.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CollaborationWait {
    /// The request the owner answers.
    pub request: String,
    /// The account asked, by name.
    pub target: String,
    /// The provider that was refused.
    pub provider: String,
    /// The model that was refused.
    pub model: String,
}

/// One bot's computer, as the right column draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ComputerInfo {
    /// `asleep`, `starting`, `awake`, or `stopped`.
    pub state: String,
    /// The image it wakes with, or empty for the agent's default.
    pub image: String,
    /// The machine's own sentence when it refused the start, or empty.
    pub message: String,
}

/// Asks the hub to start or stop one bot's computer, and reports what it now says.
///
/// The refusal is passed on rather than swallowed: a hub with no enrolled machine cannot run a
/// container, and the window has to say so instead of showing a computer that never wakes.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the reason.
pub async fn computer(address: &str, name: &str, action: &str) -> Result<ComputerInfo> {
    let body = serde_json::json!({ "name": name, "action": action });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the computer: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::COMPUTER,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the computer: {e}")))?;
    let computer = &parsed["computer"];
    Ok(ComputerInfo {
        state: computer["state"].as_str().unwrap_or("asleep").to_owned(),
        image: computer["image"].as_str().unwrap_or_default().to_owned(),
        message: parsed["message"].as_str().unwrap_or_default().to_owned(),
    })
}

/// Reads the schedules.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn schedules(address: &str) -> Result<Vec<ScheduleInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::workspace::SCHEDULES, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the schedule list: {e}")))?;
    Ok(parsed["schedules"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| ScheduleInfo {
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    bot: row["bot"].as_str().unwrap_or_default().to_owned(),
                    when: row["when"].as_str().unwrap_or_default().to_owned(),
                    state: row["state"].as_str().unwrap_or_default().to_owned(),
                    next_run_at: row["next_run_at"].as_i64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Pauses or resumes one schedule, and returns the list as it now stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the schedule.
pub async fn set_schedule_state(
    address: &str,
    name: &str,
    active: bool,
) -> Result<Vec<ScheduleInfo>> {
    let body = serde_json::json!({
        "action": if active { "resume" } else { "pause" },
        "name": name,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the schedule: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::SCHEDULES,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    schedules(address).await
}

/// One routine, as the window's panel draws it.
///
/// `read_only` is the routine's declared state: true means only read tools were offered, so the row
/// can say so. The last run's state is there because a routine that paused itself is the one fact a
/// person needs before they look at anything else.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoutineInfo {
    /// The handle a change names it by.
    pub name: String,
    /// The bot whose assistant runs.
    pub bot: String,
    /// When it fires, in words.
    pub when: String,
    /// `active` or `paused`.
    pub state: String,
    /// True when the routine declared no write.
    pub read_only: bool,
    /// The most one run may spend, in micro-units.
    pub budget_micros: i64,
    /// The last run's state, or empty when it has not run.
    pub last_state: String,
    /// The last run's tokens.
    pub last_tokens: i64,
    /// The last run's cost, in micro-units.
    pub last_cost_micros: i64,
    /// What the assistant is told to do.
    pub prompt: String,
    /// What the run is about.
    pub scope: String,
    /// The write the routine declares, or empty for read-only.
    pub write_scope: String,
    /// The reasoning effort, or empty for the provider's default.
    pub reasoning_effort: String,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    pub deliver: String,
    /// What a missed window does: `skip`, `run_once`, or `catch_up`.
    pub missed_run: String,
    /// `every` or `cron`.
    pub spec_kind: String,
    /// Seconds between runs for an interval routine, or zero for cron.
    pub interval_secs: i64,
    /// The cron expression for a cron routine, or empty.
    pub cron: String,
    /// The IANA time zone for a cron routine, or empty.
    pub timezone: String,
}

impl RoutineInfo {
    /// True when it will fire.
    #[must_use]
    pub fn active(&self) -> bool {
        self.state == "active"
    }
}

/// Reads the routines the window draws, and the sentence the profile leaves behind.
///
/// The hub omits the rows when the usage profile's routines toggle is off; it also returns the
/// message saying so, which is what the panel prints instead of an empty box.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub cannot be asked or refuses the read.
pub async fn routines(address: &str) -> Result<(Vec<RoutineInfo>, String)> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::routine::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the routine list: {e}")))?;
    let rows = parsed["routines"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| RoutineInfo {
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    bot: row["bot"].as_str().unwrap_or_default().to_owned(),
                    when: row["spec"].as_str().unwrap_or_default().to_owned(),
                    state: row["state"].as_str().unwrap_or_default().to_owned(),
                    read_only: row["read_only"].as_bool().unwrap_or(true),
                    budget_micros: row["budget_micros"].as_i64().unwrap_or(0),
                    last_state: row["last_run"]["state"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    last_tokens: row["last_run"]["tokens"].as_i64().unwrap_or(0),
                    last_cost_micros: row["last_run"]["cost_micros"].as_i64().unwrap_or(0),
                    prompt: row["prompt"].as_str().unwrap_or_default().to_owned(),
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                    write_scope: row["write_scope"].as_str().unwrap_or_default().to_owned(),
                    reasoning_effort: row["reasoning_effort"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    deliver: row["deliver"].as_str().unwrap_or_default().to_owned(),
                    missed_run: row["missed_run"].as_str().unwrap_or_default().to_owned(),
                    spec_kind: row["spec_kind"].as_str().unwrap_or_default().to_owned(),
                    interval_secs: row["interval_secs"].as_i64().unwrap_or(0),
                    cron: row["cron"].as_str().unwrap_or_default().to_owned(),
                    timezone: row["timezone"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((
        rows,
        parsed["message"].as_str().unwrap_or_default().to_owned(),
    ))
}

/// Pauses, resumes, or runs one routine, and returns the list as it now stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, naming the routine.
pub async fn routine_action(
    address: &str,
    name: &str,
    action: &str,
) -> Result<(Vec<RoutineInfo>, String)> {
    let body = serde_json::json!({ "name": name, "action": action });
    post_json(address, aerie_hub::routine::PATH, &body).await?;
    routines(address).await
}

/// The routine-add form, as the window sends it.
pub struct NewRoutineForm<'a> {
    /// The handle the other commands use.
    pub name: &'a str,
    /// The bot whose assistant runs.
    pub bot: &'a str,
    /// What the assistant is told to do.
    pub prompt: &'a str,
    /// What the routine is about.
    pub scope: &'a str,
    /// The write it declares, or empty for read-only.
    pub write_scope: &'a str,
    /// Minutes between runs.
    pub every_minutes: &'a str,
    /// A cron expression instead of an interval, or empty.
    pub cron: &'a str,
    /// The IANA time zone for a cron expression, or empty for UTC.
    pub timezone: &'a str,
    /// The cap, in dollars as a person types it.
    pub budget_dollars: &'a str,
    /// The reasoning effort, or empty for the provider's default.
    pub reasoning_effort: &'a str,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    pub deliver: &'a str,
    /// Whether a missed window is caught up.
    pub catch_up: bool,
}

/// Adds one routine from the window's form, and returns the list as it now stands.
///
/// The interval arrives in minutes because that is what a person types; the hub takes seconds. The
/// budget arrives in dollars and is stored in micro-units, the same conversion the grant form uses.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is not a number or the hub refuses.
pub async fn add_routine(
    address: &str,
    form: &NewRoutineForm<'_>,
) -> Result<(Vec<RoutineInfo>, String)> {
    let body = routine_body("add", form.name, form)?;
    post_json(address, aerie_hub::routine::PATH, &body).await?;
    routines(address).await
}

/// Edits one routine from the window's form, and returns the list as it now stands.
///
/// The name identifies the routine and stays fixed; the form replaces the other fields and timing
/// exactly as adding did, including an interval in minutes or a cron expression with its zone.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is not a number, the timing mixes an interval
/// and cron, or the hub refuses.
pub async fn edit_routine(
    address: &str,
    name: &str,
    form: &NewRoutineForm<'_>,
) -> Result<(Vec<RoutineInfo>, String)> {
    let body = routine_body("edit", name, form)?;
    post_json(address, aerie_hub::routine::PATH, &body).await?;
    routines(address).await
}

/// Builds the add or edit body the hub's `/routines` route takes.
fn routine_body(action: &str, name: &str, form: &NewRoutineForm<'_>) -> Result<serde_json::Value> {
    let NewRoutineForm {
        bot,
        prompt,
        scope,
        write_scope,
        every_minutes,
        cron,
        timezone,
        budget_dollars,
        reasoning_effort,
        deliver,
        catch_up,
        ..
    } = *form;
    let cron = cron.trim();
    let minutes = if every_minutes.trim().is_empty() && !cron.is_empty() {
        0
    } else {
        every_minutes.trim().parse::<i64>().map_err(|_| {
            aerie_core::AerieError::Invalid(format!(
                "{:?} is not a number of minutes",
                every_minutes.trim()
            ))
        })?
    };
    let interval_secs = minutes.saturating_mul(60);
    let (cron_text, zone) = if cron.is_empty() {
        ("", timezone.trim())
    } else {
        (cron, timezone.trim())
    };
    let budget = cost_cap(budget_dollars)?.unwrap_or(0);
    Ok(serde_json::json!({
        "action": action,
        "name": name.trim(),
        "bot": bot.trim(),
        "prompt": prompt.trim(),
        "scope": scope.trim(),
        "write_scope": write_scope.trim(),
        "reasoning_effort": reasoning_effort.trim(),
        "deliver": deliver.trim(),
        "budget_micros": budget,
        "interval_secs": interval_secs,
        "cron": cron_text,
        "timezone": zone,
        "missed_run": if catch_up { "catch_up" } else { "skip" },
    }))
}

/// One recent audit row, as the run trace reads it.
///
/// The detail is the row's own JSON and is never a secret by the time it is stored. The trace keeps
/// only the fields it draws: the event, the tool, the decision, and the risk the gate recorded.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuditEvent {
    /// The monitor's row identifier, which is monotonic. A trace uses it to ignore rows older than
    /// the turn it is watching.
    pub id: i64,
    /// When the hub recorded it, in seconds since the Unix epoch.
    pub ts: i64,
    /// The action, such as `tool.call`.
    pub action: String,
    /// The row's detail, which carries `tool`, `decision`, and `risk` for a call.
    pub detail: serde_json::Value,
}

/// One message, as the window's right column draws it.
///
/// The badge a person relies on is `origin`: the hub's stamp, never the sender's claim. `to` is kept
/// because it is what distinguishes a bot-to-bot message from one for the person.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MessageInfo {
    /// The sender's identifier, and the idempotency key.
    pub message_id: String,
    /// The conversation.
    pub thread_id: String,
    /// Who wrote it.
    pub from: String,
    /// Who it is for: a bot's name, or `human`.
    pub to: String,
    /// `request`, `response`, `inform`, `handoff`, `relay`, or `escalation`.
    pub kind: String,
    /// `low`, `normal`, `high`, or `blocking`.
    pub priority: String,
    /// `human`, `bot`, `system`, or `trigger`, as the hub witnessed it.
    pub origin: String,
    /// What it says.
    pub body: String,
    /// The message it answers, when it answers one.
    pub reply_to: String,
    /// The supervisor the hub relayed it through, or empty for a direct message.
    pub via: String,
    /// `private`, `squad`, or `human_visible`.
    pub visibility: String,
    /// When the hub received it.
    pub created_at: i64,
    /// When the hub delivered it, or `0` when it is still waiting.
    pub delivered_at: i64,
    /// When the recipient read it, or `0` when it is unread.
    pub read_at: i64,
}

impl MessageInfo {
    /// True when the person is the recipient.
    #[must_use]
    pub fn is_for_a_person(&self) -> bool {
        self.to == aerie_store::mailbox::HUMAN
    }

    /// The delivery state as the hub recorded it, in one word.
    #[must_use]
    pub fn state(&self) -> &'static str {
        if self.read_at > 0 {
            "read"
        } else if self.delivered_at > 0 {
            "delivered"
        } else {
            "waiting"
        }
    }

    /// True when it wants attention before ordinary work.
    #[must_use]
    pub fn is_urgent(&self) -> bool {
        matches!(self.priority.as_str(), "high" | "blocking")
    }

    /// True when the message is addressed to the person and has not been read yet.
    #[must_use]
    pub fn is_unread_for_person(&self) -> bool {
        self.is_for_a_person() && self.read_at == 0
    }

    /// True when the message is addressed to `bot` and has not been delivered yet.
    #[must_use]
    pub fn is_undelivered_for(&self, bot: &str) -> bool {
        !bot.is_empty() && self.to == bot && self.delivered_at == 0
    }
}

/// Reads one bot's mailbox from the hub.
///
/// The request carries no key, like every other window read: it goes over loopback, and ADR 0032
/// makes a loopback peer the owner on the window's routes. The bot is named in the query because the
/// route reads one mailbox at a time.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn messages(address: &str, bot: &str) -> Result<Vec<MessageInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if bot.is_empty() {
        aerie_hub::workspace::MESSAGES.to_owned()
    } else {
        format!(
            "{}?bot={}",
            aerie_hub::workspace::MESSAGES,
            bot.replace(' ', "%20")
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the mailbox: {e}")))?;
    Ok(message_rows(&parsed))
}

/// Reads recent traffic across every mailbox from the hub, for the thread view and the map's dots.
///
/// The window names a time window and a limit; it never names a recipient, so a message between two
/// bots and a message to the person are both visible. This is the same loopback read as the mailbox:
/// no key, no write, and no model.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn recent(address: &str, since: i64, limit: i64) -> Result<Vec<MessageInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!(
        "{}?since={}&limit={}",
        aerie_hub::workspace::RECENT_MESSAGES,
        since.max(0),
        limit.clamp(1, 200)
    );
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("recent messages: {e}")))?;
    Ok(message_rows(&parsed))
}

/// Reads the complete history of the newest mailbox threads, oldest first.
///
/// The window uses this for the Context → Messages view so bot-to-bot collaboration is transparent
/// and a thread older than the recent-traffic window is still readable. No key, no write.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn message_threads(address: &str, limit: i64) -> Result<Vec<MessageInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!(
        "{}?limit={}",
        aerie_hub::workspace::MESSAGE_THREADS,
        limit.clamp(1, 1000)
    );
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the thread list: {e}")))?;
    Ok(message_rows(&parsed))
}

/// Reads every stored message of one mailbox thread, oldest first.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn message_thread(address: &str, thread_id: &str) -> Result<Vec<MessageInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!(
        "{}?thread_id={}",
        aerie_hub::workspace::MESSAGE_THREAD,
        thread_id.replace(' ', "%20")
    );
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the thread history: {e}")))?;
    Ok(message_rows(&parsed))
}

/// Builds the message rows from a `messages` array.
fn message_rows(parsed: &serde_json::Value) -> Vec<MessageInfo> {
    parsed["messages"]
        .as_array()
        .map(|rows| rows.iter().map(message_info).collect())
        .unwrap_or_default()
}

fn message_info(row: &serde_json::Value) -> MessageInfo {
    MessageInfo {
        message_id: row["message_id"].as_str().unwrap_or_default().to_owned(),
        thread_id: row["thread_id"].as_str().unwrap_or_default().to_owned(),
        from: row["from"].as_str().unwrap_or_default().to_owned(),
        to: row["to"].as_str().unwrap_or_default().to_owned(),
        kind: row["kind"].as_str().unwrap_or_default().to_owned(),
        priority: row["priority"].as_str().unwrap_or_default().to_owned(),
        origin: row["origin"].as_str().unwrap_or_default().to_owned(),
        body: row["body"].as_str().unwrap_or_default().to_owned(),
        reply_to: row["reply_to"].as_str().unwrap_or_default().to_owned(),
        via: row["via"].as_str().unwrap_or_default().to_owned(),
        visibility: row["visibility"].as_str().unwrap_or_default().to_owned(),
        created_at: row["created_at"].as_i64().unwrap_or(0),
        delivered_at: row["delivered_at"].as_i64().unwrap_or(0),
        read_at: row["read_at"].as_i64().unwrap_or(0),
    }
}

/// Sends one human relay into a bot's mailbox and returns the stored envelope.
///
/// The route stamps the origin as `human`; a caller cannot claim it. The thread is the one already
/// on screen, so a reply stays in its conversation rather than starting a second one.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the body or cannot be reached.
pub async fn send_message(
    address: &str,
    to: &str,
    body: &str,
    thread_id: &str,
) -> Result<MessageInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let payload = serde_json::to_vec(&serde_json::json!({
        "to": to,
        "body": body,
        "thread_id": thread_id,
        "kind": "relay",
    }))
    .map_err(|error| aerie_core::AerieError::Storage(format!("the message body: {error}")))?;
    let request = post_request(
        &target,
        aerie_hub::workspace::MESSAGES,
        &[],
        "application/json",
        &payload,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|error| aerie_core::AerieError::Storage(format!("the message: {error}")))?;
    Ok(message_info(&parsed["message"]))
}

/// Marks the person's messages in one mailbox thread delivered and read on the hub.
///
/// Returns how many rows the hub marked. The hub only touches rows addressed to `human` in that
/// thread, so the bot-to-bot traffic in the same conversation keeps its own state.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn mark_thread_read(address: &str, thread_id: &str, bot: &str) -> Result<u64> {
    let target = aerie_hub::http::Target::parse(address)?;
    let payload = serde_json::to_vec(&serde_json::json!({
        "thread_id": thread_id,
        "bot": bot,
    }))
    .map_err(|error| aerie_core::AerieError::Storage(format!("the thread read: {error}")))?;
    let request = post_request(
        &target,
        aerie_hub::workspace::MESSAGES_READ,
        &[],
        "application/json",
        &payload,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|error| aerie_core::AerieError::Storage(format!("the thread read: {error}")))?;
    Ok(parsed["marked"].as_u64().unwrap_or(0))
}

/// One event from the hub's live run trace or its stored replay.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TraceEvent {
    /// The event's id in the live feed.
    pub id: u64,
    /// The run the event belongs to.
    pub run_id: String,
    /// The event kind, such as `model.delta` or `tool.finished`.
    pub kind: String,
    /// Unix seconds.
    pub ts: i64,
    /// The bot or actor that caused it.
    pub actor: String,
    /// The tool name on a tool event, or empty.
    pub tool: String,
    /// The clipped action on a tool event, or empty.
    pub action: String,
    /// `allowed` or `refused` on a finished tool, or empty.
    pub decision: String,
    /// The risk class on a tool event, or empty.
    pub risk: String,
    /// The state word, such as `running`, `done`, or `cancelled`.
    pub state: String,
    /// The bounded text of a `model.delta` event, or empty.
    pub text: String,
}

/// The live trace page, including which run is current and whether the ring truncated.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TracePage {
    /// Events oldest first.
    pub events: Vec<TraceEvent>,
    /// The run still in flight, when there is one.
    pub run_id: Option<String>,
    /// True when the ring dropped a gap the reader asked for.
    pub truncated: bool,
}

/// One stored run in the window's run-history picker.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct TraceRun {
    /// The run identifier.
    pub run_id: String,
    /// The bot or actor that ran it.
    pub actor: String,
    /// Unix seconds of the first stored event.
    pub first_ts: i64,
    /// Unix seconds of the last stored event.
    pub last_ts: i64,
    /// The state word of the last stored event.
    pub state: String,
    /// How many stored events the run holds.
    pub event_count: i64,
}

fn trace_event(row: &serde_json::Value) -> TraceEvent {
    TraceEvent {
        id: row["id"].as_u64().unwrap_or_else(|| {
            row["id"]
                .as_i64()
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(0)
        }),
        run_id: row["run_id"].as_str().unwrap_or_default().to_owned(),
        kind: row["kind"].as_str().unwrap_or_default().to_owned(),
        ts: row["ts"].as_i64().unwrap_or(0),
        actor: row["actor"].as_str().unwrap_or_default().to_owned(),
        tool: row["tool"].as_str().unwrap_or_default().to_owned(),
        action: row["action"].as_str().unwrap_or_default().to_owned(),
        decision: row["decision"].as_str().unwrap_or_default().to_owned(),
        risk: row["risk"].as_str().unwrap_or_default().to_owned(),
        state: row["state"].as_str().unwrap_or_default().to_owned(),
        text: row["text"]
            .as_str()
            .or_else(|| row["delta"].as_str())
            .unwrap_or_default()
            .to_owned(),
    }
}

fn trace_page(parsed: &serde_json::Value) -> TracePage {
    TracePage {
        events: parsed["events"]
            .as_array()
            .map(|rows| rows.iter().map(trace_event).collect())
            .unwrap_or_default(),
        run_id: parsed["run_id"]
            .as_str()
            .filter(|run| !run.is_empty())
            .map(str::to_owned),
        truncated: parsed["truncated"].as_bool().unwrap_or(false),
    }
}

/// Reads the hub's live run-event feed after `since`.
///
/// This is the window's loopback read of `/window/trace`; it carries `model.delta` and tool events
/// as they are emitted and invents no step of its own.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn trace(address: &str, since: u64) -> Result<TracePage> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/trace?since={since}");
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the run trace: {e}")))?;
    Ok(trace_page(&parsed))
}

/// Lists the hub's recent stored runs, newest first, for the run-history picker.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn trace_runs(address: &str, limit: usize) -> Result<Vec<TraceRun>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/trace/runs?limit={}", limit.clamp(1, 100));
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the run history: {e}")))?;
    serde_json::from_value(parsed["runs"].clone())
        .map_err(|e| aerie_core::AerieError::Storage(format!("the run history rows: {e}")))
}

/// Reads one finished run's stored events, oldest first, without changing anything.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn trace_run(address: &str, run_id: &str) -> Result<Vec<TraceEvent>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/trace?run={}", encode_query(run_id));
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the run replay: {e}")))?;
    Ok(trace_page(&parsed).events)
}

/// Reads the hub's recent audit rows for the run trace.
///
/// This is the window's existing loopback read: `/window/audit` is the admin read, and a loopback
/// peer is the owner (ADR 0032). The trace does not invent an event stream: it draws the rows the
/// hub already writes as a tool call finishes.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn audit(address: &str) -> Result<Vec<AuditEvent>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, "/window/audit", &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the audit rows: {e}")))?;
    Ok(parsed["events"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| AuditEvent {
                    id: row["id"].as_i64().unwrap_or(0),
                    ts: row["ts"].as_i64().unwrap_or(0),
                    action: row["action"].as_str().unwrap_or_default().to_owned(),
                    detail: row["detail"].clone(),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// One totals row from the usage ledger.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UsageTotals {
    /// Calls made.
    pub calls: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Millionths of a dollar.
    pub cost_micros: i64,
    /// Calls whose model has no price.
    pub unpriced_calls: i64,
}

impl UsageTotals {
    /// Input and output together.
    #[must_use]
    pub fn tokens(&self) -> i64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// One grouped usage row: an agent, model, provider, user, or project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageGroup {
    /// The identifier, or empty when the call named none.
    pub key: String,
    /// The group's totals.
    pub totals: UsageTotals,
}

/// One hour's totals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsageHour {
    /// The first second of the hour.
    pub hour: i64,
    /// The hour's totals.
    pub totals: UsageTotals,
}

/// One model call that has not finished.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageActive {
    /// The run it belongs to.
    pub run_id: String,
    /// The bot that made the call.
    pub bot_id: String,
    /// The model.
    pub model: String,
    /// Input tokens so far.
    pub input_tokens: i64,
    /// Output tokens so far.
    pub output_tokens: i64,
    /// Cost so far.
    pub cost_micros: i64,
    /// True when the numbers are an estimate.
    pub estimated: bool,
    /// When it started.
    pub started_at: i64,
    /// `running`.
    pub status: String,
}

/// The dashboard's Overview read.
#[derive(Clone, Debug, Default)]
pub struct UsageOverview {
    /// The range the hub resolved.
    pub range: String,
    /// Start, inclusive.
    pub from: i64,
    /// End, exclusive.
    pub to: i64,
    /// The range's totals.
    pub totals: UsageTotals,
    /// One bucket per hour that had a call.
    pub hours: Vec<UsageHour>,
    /// Per-agent totals.
    pub agents: Vec<UsageGroup>,
    /// Calls still running.
    pub active: Vec<UsageActive>,
    /// Messages waiting behind a turn for the installation's owner.
    pub queue_depth: i64,
    /// Approvals usable now, waiting on a person.
    pub approvals_pending: i64,
}

/// One run in the dashboard's run history.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageRun {
    /// The run identifier, or the call's own identifier when the row named no run.
    pub run_id: String,
    /// True when the identifier is synthetic because the call had no run.
    pub synthetic: bool,
    /// The bot that made the calls.
    pub bot_id: String,
    /// The model the calls used.
    pub model: String,
    /// The provider the calls went to.
    pub provider: String,
    /// The calls in the run.
    pub calls: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Millionths of a dollar.
    pub cost_micros: i64,
    /// Calls with no price.
    pub unpriced_calls: i64,
    /// True when any call has no price.
    pub unpriced: bool,
    /// When the first call started.
    pub started_at: i64,
    /// When the last call finished, or zero while the run is running.
    pub finished_at: i64,
    /// `running`, `failed`, `refused`, or `done`.
    pub status: String,
}

impl UsageRun {
    /// Input and output together.
    #[must_use]
    pub fn tokens(&self) -> i64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// The dashboard's Runs read.
#[derive(Clone, Debug, Default)]
pub struct UsageRuns {
    /// The range the hub resolved.
    pub range: String,
    /// Start, inclusive.
    pub from: i64,
    /// End, exclusive.
    pub to: i64,
    /// Newest first.
    pub runs: Vec<UsageRun>,
}

/// The grouped Costs read.
#[derive(Clone, Debug, Default)]
pub struct UsageGrouped {
    /// The range the hub resolved.
    pub range: String,
    /// Start, inclusive.
    pub from: i64,
    /// End, exclusive.
    pub to: i64,
    /// The group's name: agent, model, provider, user, project, or hour.
    pub group: String,
    /// The range's totals.
    pub totals: UsageTotals,
    /// The grouped totals.
    pub groups: Vec<UsageGroup>,
}

/// One member of a team, with their spend only when the viewer may read it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageTeamMember {
    /// The display name or username.
    pub name: String,
    /// `invited`, `active`, `suspended`, or `left`.
    pub status: String,
    /// The member's totals for the range, or `None` when per-person spend is not visible.
    pub spend: Option<UsageTotals>,
}

/// One role binding on a team.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageTeamBinding {
    /// The member's display name.
    pub member: String,
    /// The role name.
    pub role: String,
    /// `team`, `project`, or `machine`.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// The scope's name as a person reads it.
    pub scope_name: String,
}

/// One invitation on a team. No token or hash is part of this shape.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageTeamInvitation {
    /// The role the acceptance grants.
    pub role: String,
    /// `team`, `project`, or `machine`.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// The scope's name as a person reads it.
    pub scope_name: String,
    /// The account the invitation names, or empty for a link.
    pub email: String,
    /// When it stops working.
    pub expires_at: i64,
    /// True when somebody accepted it.
    pub accepted: bool,
    /// True when it was revoked.
    pub revoked: bool,
}

/// One team on the manager dashboard's Team tab.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsageTeam {
    /// The team identifier.
    pub id: String,
    /// The team name.
    pub name: String,
    /// The slug.
    pub slug: String,
    /// True when the viewer may see this team's per-person spend.
    pub per_person: bool,
    /// The members, with spend only when permitted.
    pub members: Vec<UsageTeamMember>,
    /// The role names the team can grant.
    pub roles: Vec<String>,
    /// The role bindings.
    pub bindings: Vec<UsageTeamBinding>,
    /// The invitations with their state.
    pub invitations: Vec<UsageTeamInvitation>,
}

/// The manager dashboard's Team read.
#[derive(Clone, Debug, Default)]
pub struct UsageTeamRead {
    /// The range the hub resolved.
    pub range: String,
    /// Start, inclusive.
    pub from: i64,
    /// End, exclusive.
    pub to: i64,
    /// The aggregate totals for the range.
    pub totals: UsageTotals,
    /// The teams.
    pub teams: Vec<UsageTeam>,
}

fn usage_totals_of(value: &serde_json::Value) -> UsageTotals {
    UsageTotals {
        calls: value["calls"].as_i64().unwrap_or(0),
        input_tokens: value["input_tokens"].as_i64().unwrap_or(0),
        output_tokens: value["output_tokens"].as_i64().unwrap_or(0),
        cost_micros: value["cost_micros"].as_i64().unwrap_or(0),
        unpriced_calls: value["unpriced_calls"].as_i64().unwrap_or(0),
    }
}

fn usage_groups_of(value: &serde_json::Value) -> Vec<UsageGroup> {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| UsageGroup {
                    key: row["key"].as_str().unwrap_or_default().to_owned(),
                    totals: usage_totals_of(&row["totals"]),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The manager switches, as the hub holds them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ManagementState {
    /// Whether the Manage surface and the cost overlay are on.
    pub dashboard_enabled: bool,
    /// Whether the broadcast may run.
    pub broadcast_enabled: bool,
    /// `lan` or `public`.
    pub broadcast_scope: String,
    /// Whether a broadcast token exists; its value is never returned by a read.
    pub broadcast_token_present: bool,
    /// The sentence naming who may change the switches.
    pub change_rule: String,
    /// When it last changed.
    pub updated_at: i64,
    /// Who last changed it.
    pub updated_by: String,
    /// The plaintext token, returned only by the enable call that minted it.
    pub broadcast_token: String,
    /// The persisted address of the separate broadcast process, or empty.
    pub broadcast_url: String,
}

fn management_of(parsed: &serde_json::Value) -> ManagementState {
    ManagementState {
        dashboard_enabled: parsed["dashboard_enabled"].as_bool().unwrap_or(false),
        broadcast_enabled: parsed["broadcast_enabled"].as_bool().unwrap_or(false),
        broadcast_scope: parsed["broadcast_scope"]
            .as_str()
            .unwrap_or("lan")
            .to_owned(),
        broadcast_token_present: parsed["broadcast_token_present"].as_bool().unwrap_or(false),
        change_rule: parsed["change_rule"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        updated_at: parsed["updated_at"].as_i64().unwrap_or(0),
        updated_by: parsed["updated_by"].as_str().unwrap_or_default().to_owned(),
        broadcast_token: parsed["broadcast_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        broadcast_url: parsed["broadcast_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    }
}

/// Reads the manager switches.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn management(address: &str) -> Result<ManagementState> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, "/window/management", &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the management state: {e}")))?;
    Ok(management_of(&parsed))
}

/// Changes one manager switch.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn management_change(
    address: &str,
    action: &str,
    scope: Option<&str>,
) -> Result<ManagementState> {
    let body = match scope {
        Some(scope) => serde_json::json!({ "action": action, "scope": scope }),
        None => serde_json::json!({ "action": action }),
    };
    post_management(address, &body).await
}

/// Stores the address of the separate broadcast process.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn management_set_broadcast_url(address: &str, url: &str) -> Result<ManagementState> {
    let body = serde_json::json!({ "action": "broadcast-url", "url": url });
    post_management(address, &body).await
}

/// Posts one management body and reads the state it answers with.
async fn post_management(address: &str, body: &serde_json::Value) -> Result<ManagementState> {
    let target = aerie_hub::http::Target::parse(address)?;
    let bytes = serde_json::to_vec(body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the management body: {e}")))?;
    let request = post_request(
        &target,
        "/window/management",
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the management answer: {e}")))?;
    Ok(management_of(&parsed))
}

/// One bot's budget, narrowing lists, and what it has spent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BotLimits {
    /// The identifier.
    pub id: String,
    /// The name the selector shows.
    pub name: String,
    /// The squad it belongs to, or empty.
    pub squad: String,
    /// Tokens allowed in one UTC day; zero is no cap.
    pub daily_tokens: i64,
    /// Millionths of a dollar allowed in one UTC month; zero is no cap.
    pub monthly_cost_micros: i64,
    /// Tokens spent since the start of the UTC day.
    pub spent_today_tokens: i64,
    /// Millionths of a dollar spent since the start of the UTC month.
    pub spent_month_micros: i64,
    /// The projects it may work on; empty means every project.
    pub projects: Vec<String>,
    /// The tools it may ask for; empty means every tool it was offered.
    pub tools: Vec<String>,
}

/// One squad's pool and what its bots have spent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SquadLimits {
    /// The identifier.
    pub id: String,
    /// The name the selector shows.
    pub name: String,
    /// Tokens allowed in one UTC day; zero is no cap.
    pub daily_tokens: i64,
    /// Millionths of a dollar allowed in one UTC month; zero is no cap.
    pub monthly_cost_micros: i64,
    /// Tokens every bot in the squad spent since the start of the UTC day.
    pub spent_today_tokens: i64,
    /// Millionths of a dollar every bot in the squad spent since the start of the UTC month.
    pub spent_month_micros: i64,
}

/// The budgets and narrowing permissions, as the Settings section draws them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LimitsBoard {
    /// Every bot, in name order.
    pub bots: Vec<BotLimits>,
    /// Every squad, in creation order.
    pub squads: Vec<SquadLimits>,
    /// The catalogue's tool names, for the picker.
    pub tools: Vec<String>,
    /// The sentence explaining what zero and empty mean.
    pub meaning: String,
}

fn bot_limits_of(row: &serde_json::Value) -> BotLimits {
    BotLimits {
        id: row["id"].as_str().unwrap_or_default().to_owned(),
        name: row["name"].as_str().unwrap_or_default().to_owned(),
        squad: row["squad"].as_str().unwrap_or_default().to_owned(),
        daily_tokens: row["daily_tokens"].as_i64().unwrap_or(0),
        monthly_cost_micros: row["monthly_cost_micros"].as_i64().unwrap_or(0),
        spent_today_tokens: row["spent_today_tokens"].as_i64().unwrap_or(0),
        spent_month_micros: row["spent_month_micros"].as_i64().unwrap_or(0),
        projects: strings(&row["projects"]),
        tools: strings(&row["tools"]),
    }
}

fn squad_limits_of(row: &serde_json::Value) -> SquadLimits {
    SquadLimits {
        id: row["id"].as_str().unwrap_or_default().to_owned(),
        name: row["name"].as_str().unwrap_or_default().to_owned(),
        daily_tokens: row["daily_tokens"].as_i64().unwrap_or(0),
        monthly_cost_micros: row["monthly_cost_micros"].as_i64().unwrap_or(0),
        spent_today_tokens: row["spent_today_tokens"].as_i64().unwrap_or(0),
        spent_month_micros: row["spent_month_micros"].as_i64().unwrap_or(0),
    }
}

/// Reads a limits answer into the board the window draws.
fn limits_of(parsed: &serde_json::Value) -> LimitsBoard {
    LimitsBoard {
        bots: parsed["bots"]
            .as_array()
            .map(|rows| rows.iter().map(bot_limits_of).collect())
            .unwrap_or_default(),
        squads: parsed["squads"]
            .as_array()
            .map(|rows| rows.iter().map(squad_limits_of).collect())
            .unwrap_or_default(),
        tools: strings(&parsed["tools"]),
        meaning: parsed["meaning"].as_str().unwrap_or_default().to_owned(),
    }
}

/// Reads every bot's budget and narrowing lists, every squad's pool, and the catalogue.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn limits(address: &str) -> Result<LimitsBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, "/window/limits", &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the limits state: {e}")))?;
    Ok(limits_of(&parsed))
}

/// Saves one bot's daily tokens and monthly micro-units.
///
/// Zero turns a cap off. The hub's answer is the whole board, so the window redraws
/// only what the hub stored.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn save_bot_budget(
    address: &str,
    bot: &str,
    daily_tokens: i64,
    monthly_cost_micros: i64,
) -> Result<LimitsBoard> {
    post_limits(
        address,
        &serde_json::json!({
            "action": "bot-budget",
            "bot": bot,
            "daily_tokens": daily_tokens,
            "monthly_cost_micros": monthly_cost_micros,
        }),
    )
    .await
}

/// Replaces one bot's project scope, where an empty list allows every project.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn save_bot_projects(
    address: &str,
    bot: &str,
    projects: &[String],
) -> Result<LimitsBoard> {
    post_limits(
        address,
        &serde_json::json!({
            "action": "bot-projects",
            "bot": bot,
            "projects": projects,
        }),
    )
    .await
}

/// Replaces one bot's tool allowlist, where an empty list allows every offered tool.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn save_bot_tools(address: &str, bot: &str, tools: &[String]) -> Result<LimitsBoard> {
    post_limits(
        address,
        &serde_json::json!({
            "action": "bot-tools",
            "bot": bot,
            "tools": tools,
        }),
    )
    .await
}

/// Saves one squad's pool.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn save_squad_budget(
    address: &str,
    squad: &str,
    daily_tokens: i64,
    monthly_cost_micros: i64,
) -> Result<LimitsBoard> {
    post_limits(
        address,
        &serde_json::json!({
            "action": "squad-budget",
            "squad": squad,
            "daily_tokens": daily_tokens,
            "monthly_cost_micros": monthly_cost_micros,
        }),
    )
    .await
}

/// Posts one limits body and reads the board it answers with.
async fn post_limits(address: &str, body: &serde_json::Value) -> Result<LimitsBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let bytes = serde_json::to_vec(body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the limits body: {e}")))?;
    let request = post_request(&target, "/window/limits", &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the limits answer: {e}")))?;
    Ok(limits_of(&parsed))
}

/// Reads the manager dashboard's Overview.
///
/// The route is behind the dashboard switch; a hub whose manager has not enabled it answers
/// not-found and this returns that sentence, rather than drawing zeroes as if the ledger were empty.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn usage_overview(address: &str, range: &str) -> Result<UsageOverview> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/overview?range={}", range.replace(' ', "%20"));
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the overview: {e}")))?;
    Ok(UsageOverview {
        range: parsed["range"].as_str().unwrap_or(range).to_owned(),
        from: parsed["from"].as_i64().unwrap_or(0),
        to: parsed["to"].as_i64().unwrap_or(0),
        totals: usage_totals_of(&parsed["totals"]),
        hours: parsed["hours"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| UsageHour {
                        hour: row["hour"].as_i64().unwrap_or(0),
                        totals: usage_totals_of(&row["totals"]),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        agents: usage_groups_of(&parsed["agents"]),
        active: parsed["active"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| UsageActive {
                        run_id: row["run_id"].as_str().unwrap_or_default().to_owned(),
                        bot_id: row["bot_id"].as_str().unwrap_or_default().to_owned(),
                        model: row["model"].as_str().unwrap_or_default().to_owned(),
                        input_tokens: row["input_tokens"].as_i64().unwrap_or(0),
                        output_tokens: row["output_tokens"].as_i64().unwrap_or(0),
                        cost_micros: row["cost_micros"].as_i64().unwrap_or(0),
                        estimated: row["estimated"].as_bool().unwrap_or(true),
                        started_at: row["started_at"].as_i64().unwrap_or(0),
                        status: row["status"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        queue_depth: parsed["queue_depth"].as_i64().unwrap_or(0),
        approvals_pending: parsed["approvals_pending"].as_i64().unwrap_or(0),
    })
}

/// Reads the manager dashboard's run history.
///
/// The route is behind the dashboard switch, like the overview, so a hub whose manager has not
/// enabled it answers not-found and this returns that sentence rather than an empty table.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn usage_runs(address: &str, range: &str) -> Result<UsageRuns> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/runs?range={range}");
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the runs: {e}")))?;
    Ok(UsageRuns {
        range: parsed["range"].as_str().unwrap_or(range).to_owned(),
        from: parsed["from"].as_i64().unwrap_or(0),
        to: parsed["to"].as_i64().unwrap_or(0),
        runs: parsed["runs"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| UsageRun {
                        run_id: row["run_id"].as_str().unwrap_or_default().to_owned(),
                        synthetic: row["synthetic"].as_bool().unwrap_or(false),
                        bot_id: row["bot_id"].as_str().unwrap_or_default().to_owned(),
                        model: row["model"].as_str().unwrap_or_default().to_owned(),
                        provider: row["provider"].as_str().unwrap_or_default().to_owned(),
                        calls: row["calls"].as_i64().unwrap_or(0),
                        input_tokens: row["input_tokens"].as_i64().unwrap_or(0),
                        output_tokens: row["output_tokens"].as_i64().unwrap_or(0),
                        cost_micros: row["cost_micros"].as_i64().unwrap_or(0),
                        unpriced_calls: row["unpriced_calls"].as_i64().unwrap_or(0),
                        unpriced: row["unpriced"].as_bool().unwrap_or(false),
                        started_at: row["started_at"].as_i64().unwrap_or(0),
                        finished_at: row["finished_at"].as_i64().unwrap_or(0),
                        status: row["status"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Reads one grouped Costs view.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn usage_grouped(address: &str, range: &str, group: &str) -> Result<UsageGrouped> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/usage?range={range}&group={group}");
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the usage: {e}")))?;
    Ok(UsageGrouped {
        range: parsed["range"].as_str().unwrap_or(range).to_owned(),
        from: parsed["from"].as_i64().unwrap_or(0),
        to: parsed["to"].as_i64().unwrap_or(0),
        group: parsed["group"].as_str().unwrap_or(group).to_owned(),
        totals: usage_totals_of(&parsed["totals"]),
        groups: usage_groups_of(&parsed["groups"]),
    })
}

/// Reads the manager dashboard's Team view.
///
/// The route is behind the dashboard switch, like the other management reads. Per-person spend is
/// present only where the hub decided the viewer may see it; a refused member row has no spend.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn usage_team(address: &str, range: &str) -> Result<UsageTeamRead> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/team?range={range}");
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the team read: {e}")))?;
    Ok(usage_team_of(&parsed, range))
}

pub(crate) fn usage_team_of(parsed: &serde_json::Value, range: &str) -> UsageTeamRead {
    UsageTeamRead {
        range: parsed["range"].as_str().unwrap_or(range).to_owned(),
        from: parsed["from"].as_i64().unwrap_or(0),
        to: parsed["to"].as_i64().unwrap_or(0),
        totals: usage_totals_of(&parsed["totals"]),
        teams: parsed["teams"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| UsageTeam {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        name: row["name"].as_str().unwrap_or_default().to_owned(),
                        slug: row["slug"].as_str().unwrap_or_default().to_owned(),
                        per_person: row["per_person"].as_bool().unwrap_or(false),
                        members: row["members"]
                            .as_array()
                            .map(|members| {
                                members
                                    .iter()
                                    .map(|member| UsageTeamMember {
                                        name: member["name"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        status: member["status"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        spend: member
                                            .get("spend")
                                            .filter(|value| value.is_object())
                                            .map(usage_totals_of),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        roles: row["roles"]
                            .as_array()
                            .map(|roles| {
                                roles
                                    .iter()
                                    .filter_map(|role| role.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default(),
                        bindings: row["bindings"]
                            .as_array()
                            .map(|bindings| {
                                bindings
                                    .iter()
                                    .map(|binding| UsageTeamBinding {
                                        member: binding["member"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        role: binding["role"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_type: binding["scope_type"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_id: binding["scope_id"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_name: binding["scope_name"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        invitations: row["invitations"]
                            .as_array()
                            .map(|invitations| {
                                invitations
                                    .iter()
                                    .map(|invitation| UsageTeamInvitation {
                                        role: invitation["role"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_type: invitation["scope_type"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_id: invitation["scope_id"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        scope_name: invitation["scope_name"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        email: invitation["email"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .to_owned(),
                                        expires_at: invitation["expires_at"].as_i64().unwrap_or(0),
                                        accepted: invitation["accepted"].as_bool().unwrap_or(false),
                                        revoked: invitation["revoked"].as_bool().unwrap_or(false),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// One key in a provider's pool, as the window reads it.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderKey {
    /// The key identifier.
    pub id: String,
    /// The label a person chose.
    pub label: String,
    /// False when a person turned it off.
    pub enabled: bool,
    /// Daily token cap; zero is no cap.
    pub tokens_per_day: i64,
    /// Monthly cost cap in millionths of a dollar; zero is no cap.
    pub micros_per_month: i64,
    /// Requests per rolling minute; zero is no cap.
    pub requests_per_minute: i64,
    /// The second quarantine ends, or none.
    pub quarantined_until: Option<i64>,
    /// The last refusal a person reads.
    pub last_error: Option<String>,
    /// When the router last chose it.
    pub last_used_at: Option<i64>,
    /// What it spent today.
    pub today: ProviderKeyToday,
    /// What it spent this month, in millionths.
    pub month_cost_micros: i64,
    /// Per-model usage today.
    pub models: Vec<ProviderKeyModel>,
    /// `healthy`, `disabled`, `quarantined`, `daily_cap`, or `monthly_cap`.
    pub status: String,
    /// True for the key the router would choose next.
    pub next: bool,
}

/// One key's usage today.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderKeyToday {
    /// Calls made.
    pub calls: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Input and output together.
    pub tokens: i64,
    /// Millionths of a dollar.
    pub cost_micros: i64,
    /// True when a call's model has no price.
    pub unpriced: bool,
}

/// One model's usage on one key today.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderKeyModel {
    /// The model name.
    pub model: String,
    /// Calls made.
    pub calls: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Millionths of a dollar.
    pub cost_micros: i64,
}

/// The key-pool read for one provider.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderKeys {
    /// The provider name.
    pub provider: String,
    /// True when the pool is empty and the provider's own credential is used.
    pub provider_key_in_use: bool,
    /// The key the router would choose now.
    pub next_key_id: Option<String>,
    /// The keys.
    pub keys: Vec<ProviderKey>,
    /// The result of a test action, when that was the action.
    pub test: Option<ProviderKeyTest>,
}

/// The result of testing one key against its provider.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ProviderKeyTest {
    /// True when the provider accepted the key and answered `/models`.
    pub ok: bool,
    /// The key's label.
    pub label: String,
    /// How many models the provider listed.
    pub models: i64,
    /// A sentence for the panel.
    pub message: String,
}

async fn provider_key_body(address: &str, path: &str, body: Option<&[u8]>) -> Result<ProviderKeys> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = match body {
        Some(body) => post_request(&target, path, &[], "application/json", body)?,
        None => get_request(&target, path, &[])?,
    };
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the key pool: {e}")))
}

/// Reads one provider's key pool.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn provider_keys(address: &str, provider: &str) -> Result<ProviderKeys> {
    let path = format!("/providers/keys?provider={}", provider.replace(' ', "%20"));
    provider_key_body(address, &path, None).await
}

/// Changes one key and returns the pool as the hub now holds it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
#[allow(clippy::too_many_arguments)]
pub async fn provider_key_change(
    address: &str,
    provider: &str,
    action: &str,
    id: &str,
    label: &str,
    credential: &str,
    tokens_per_day: i64,
    micros_per_month: i64,
    requests_per_minute: i64,
    seconds: i64,
    reason: &str,
) -> Result<ProviderKeys> {
    let body = serde_json::json!({
        "provider": provider,
        "action": action,
        "id": id,
        "label": label,
        "credential": credential,
        "tokens_per_day": tokens_per_day,
        "micros_per_month": micros_per_month,
        "requests_per_minute": requests_per_minute,
        "seconds": seconds,
        "reason": reason,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the key body: {e}")))?;
    provider_key_body(address, "/providers/keys", Some(&bytes)).await
}

/// Reads the bots, creating the installation's own on a hub that has none.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn bots(address: &str) -> Result<Vec<BotInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::workspace::BOTS, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the bot list: {e}")))?;
    Ok(bots_in(&parsed))
}

/// The bots one answer holds.
fn bots_in(body: &serde_json::Value) -> Vec<BotInfo> {
    body["bots"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| BotInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    model: row["model"].as_str().unwrap_or_default().to_owned(),
                    instructions: row["instructions"].as_str().unwrap_or_default().to_owned(),
                    enabled: row["enabled"].as_bool().unwrap_or(false),
                    permissions: row["permissions"].as_str().unwrap_or("ask").to_owned(),
                    computer: row["computer"].as_str().unwrap_or("asleep").to_owned(),
                    image: row["image"].as_str().unwrap_or_default().to_owned(),
                    color: row["color"].as_str().unwrap_or_default().to_owned(),
                    workspace: row["workspace"].as_str().unwrap_or_default().to_owned(),
                    workspace_path: row["workspace_path"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    network: row["network"].as_str().unwrap_or("off").to_owned(),
                    network_hosts: row["network_hosts"].as_str().unwrap_or_default().to_owned(),
                    role: row["role"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The installation's usage profile, as the hub stores it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileInfo {
    /// `solo`, `small_team`, `release_squad`, or `custom`.
    pub name: String,
    /// Squads: the bot list beyond one planner, and the squad surfaces.
    pub squads: bool,
    /// The task board.
    pub board: bool,
    /// Routines: the schedules the window draws today.
    pub routines: bool,
    /// The shared workspace.
    pub workspace: bool,
    /// Lab topology and exclusive resource locks.
    pub lab: bool,
    /// Connectors and the integration surfaces.
    pub integrations: bool,
    /// The number of squads a person may have, from the installation's setting.
    pub cap: i64,
    /// The profiles the first run offers, canonical names.
    pub offered: Vec<String>,
    /// The profiles an administrator has hidden from the first run.
    pub hidden: Vec<String>,
}

/// What changing the profile did, in the hub's words.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileChange {
    /// The profile as it is now stored.
    pub profile: ProfileInfo,
    /// Bots the profile named that did not exist and were created now.
    pub created: Vec<String>,
    /// Bots the profile named that already existed.
    pub present: Vec<String>,
    /// Bots that exist and that the profile does not name. None was deleted.
    pub kept: Vec<String>,
    /// One sentence saying what happened, including what stayed.
    pub message: String,
}

/// Reads the installation's usage profile.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn profile(address: &str) -> Result<ProfileInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::profile::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the profile: {e}")))?;
    let mut profile = profile_in(&parsed["profile"]);
    profile.cap = parsed["cap"].as_i64().unwrap_or(profile.cap);
    profile.offered = names_in(&parsed["offered"]);
    profile.hidden = names_in(&parsed["hidden"]);
    Ok(profile)
}

/// Records a new answer to "How do you work?", and returns what it did.
///
/// A named profile's toggles are its template, so only a Custom answer sends toggles; the hub keeps
/// the stored value of any toggle the request leaves out.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot
/// be reached.
pub async fn save_profile(
    address: &str,
    name: &str,
    toggles: Option<&ProfileInfo>,
) -> Result<ProfileChange> {
    let mut body = serde_json::json!({ "profile": name });
    if let Some(toggles) = toggles {
        body["squads"] = serde_json::Value::Bool(toggles.squads);
        body["board"] = serde_json::Value::Bool(toggles.board);
        body["routines"] = serde_json::Value::Bool(toggles.routines);
        body["workspace"] = serde_json::Value::Bool(toggles.workspace);
        body["lab"] = serde_json::Value::Bool(toggles.lab);
        body["integrations"] = serde_json::Value::Bool(toggles.integrations);
    }
    post_profile(address, body).await
}

/// Sets the number of squads a person may have.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the cap or it cannot be reached.
pub async fn set_squad_cap(address: &str, cap: i64) -> Result<ProfileChange> {
    post_profile(address, serde_json::json!({"action": "cap", "cap": cap})).await
}

/// Turns squads and the board on without creating a bot.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn promote_profile(address: &str) -> Result<ProfileChange> {
    post_profile(address, serde_json::json!({"action": "promote"})).await
}

/// Turns squads off once the named planner owns all the open work.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the collapse or cannot be reached.
pub async fn collapse_profile(address: &str, planner: &str) -> Result<ProfileChange> {
    post_profile(
        address,
        serde_json::json!({"action": "collapse", "planner": planner}),
    )
    .await
}

/// Hides one profile from the first run.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the name or cannot be reached.
pub async fn hide_profile(address: &str, name: &str) -> Result<ProfileChange> {
    post_profile(address, serde_json::json!({"action": "hide", "name": name})).await
}

/// Offers one profile in the first run again.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the name or cannot be reached.
pub async fn show_profile(address: &str, name: &str) -> Result<ProfileChange> {
    post_profile(address, serde_json::json!({"action": "show", "name": name})).await
}

/// Posts one profile body and reads the answer every profile action shares.
async fn post_profile(address: &str, body: serde_json::Value) -> Result<ProfileChange> {
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the profile: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::profile::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the profile answer: {e}")))?;
    let mut profile = profile_in(&parsed["profile"]);
    profile.cap = parsed["cap"].as_i64().unwrap_or(profile.cap);
    profile.offered = names_in(&parsed["offered"]);
    profile.hidden = names_in(&parsed["hidden"]);
    Ok(ProfileChange {
        profile,
        created: names_in(&parsed["created"]),
        present: names_in(&parsed["present"]),
        kept: names_in(&parsed["kept"]),
        message: parsed["message"].as_str().unwrap_or_default().to_owned(),
    })
}

/// One profile out of the hub's answer.
fn profile_in(value: &serde_json::Value) -> ProfileInfo {
    ProfileInfo {
        name: value["name"].as_str().unwrap_or_default().to_owned(),
        squads: value["squads"].as_bool().unwrap_or(false),
        board: value["board"].as_bool().unwrap_or(false),
        routines: value["routines"].as_bool().unwrap_or(false),
        workspace: value["workspace"].as_bool().unwrap_or(false),
        lab: value["lab"].as_bool().unwrap_or(false),
        integrations: value["integrations"].as_bool().unwrap_or(false),
        // The cap and the offered/hidden lists sit beside the profile in the answer.
        cap: 3,
        offered: Vec::new(),
        hidden: Vec::new(),
    }
}

/// A list of bot names out of the hub's answer.
fn names_in(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// One task on the squad's board, as the hub answers it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BoardTaskInfo {
    /// The identifier, which a write names.
    pub id: String,
    /// What the task is.
    pub title: String,
    /// The board state's canonical spelling.
    pub state: String,
    /// `low`, `normal`, `high`, or `urgent`.
    pub priority: String,
    /// The owner's name, or empty while nobody has it.
    pub owner: String,
    /// The evidence the task produced, or empty.
    pub evidence: String,
    /// The named blocker, or empty.
    pub blocker: String,
    /// The pack task type the task declares, or empty.
    pub task_type: String,
    /// The role the task needs, or empty when any member may take it.
    pub required_role: String,
    /// The title of the type's template, or empty.
    pub type_title: String,
}

/// The board a squad works from.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BoardInfo {
    /// Whether the profile lets the window draw it.
    pub on: bool,
    /// What the hub says about the surface — a hidden board's sentence, or an empty one's.
    pub message: String,
    /// The tasks, oldest first. The window groups them by state.
    pub tasks: Vec<BoardTaskInfo>,
}

/// Reads the selected squad's board.
///
/// The squad is named as a query value; an empty one asks for the installation's first squad, which
/// is what the window draws when it has no squad picker yet.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn board(address: &str, squad: &str) -> Result<BoardInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if squad.is_empty() {
        aerie_hub::board::PATH.to_owned()
    } else {
        format!(
            "{}?squad={}",
            aerie_hub::board::PATH,
            squad.replace(' ', "%20")
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the board: {e}")))?;
    Ok(board_in(&parsed))
}

/// Adds one task to the selected squad's board, and returns the board as it now stands.
///
/// The title is the only thing the window's empty-state form asks for; the priority is the board's
/// ordinary `normal`, and a person can change either from the command line later.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses (an empty title, a profile that hides the
/// board) or cannot be reached.
pub async fn add_board_task(address: &str, squad: &str, title: &str) -> Result<BoardInfo> {
    let path = if squad.is_empty() {
        aerie_hub::board::PATH.to_owned()
    } else {
        format!(
            "{}?squad={}",
            aerie_hub::board::PATH,
            squad.replace(' ', "%20")
        )
    };
    let body = serde_json::json!({ "action": "add", "title": title, "priority": "normal" });
    let parsed = post_json(address, &path, &body).await?;
    Ok(board_in(&parsed))
}

/// One board out of the hub's answer.
fn board_in(value: &serde_json::Value) -> BoardInfo {
    BoardInfo {
        on: value["on"].as_bool().unwrap_or(false),
        message: value["message"].as_str().unwrap_or_default().to_owned(),
        tasks: value["tasks"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| BoardTaskInfo {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        title: row["title"].as_str().unwrap_or_default().to_owned(),
                        state: row["state"].as_str().unwrap_or_default().to_owned(),
                        priority: row["priority"].as_str().unwrap_or_default().to_owned(),
                        owner: row["owner"].as_str().unwrap_or_default().to_owned(),
                        evidence: row["evidence"].as_str().unwrap_or_default().to_owned(),
                        blocker: row["blocker"].as_str().unwrap_or_default().to_owned(),
                        task_type: row["task_type"].as_str().unwrap_or_default().to_owned(),
                        required_role: row["required_role"].as_str().unwrap_or_default().to_owned(),
                        type_title: row["type_title"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// One file in the squad's shared workspace, as the window lists it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceFileInfo {
    /// The path inside the workspace.
    pub path: String,
    /// The newest version's number.
    pub version: i64,
    /// The bot that wrote it, or empty for the template the hub made.
    pub author: String,
    /// When it was written, as the hub prints it.
    pub when: String,
}

/// One version of the selected file, with the diff it recorded.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceVersionInfo {
    /// One-based.
    pub version: i64,
    /// The bot that wrote it, or empty.
    pub author: String,
    /// When it was written, as the hub prints it.
    pub when: String,
    /// The unified line diff from the version before it.
    pub diff: String,
}

/// The squad's shared workspace, as the window reads it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceInfo {
    /// Whether the profile lets the window draw it.
    pub on: bool,
    /// What the hub says about the surface — a hidden workspace's sentence, or an empty one's.
    pub message: String,
    /// The files, in path order.
    pub files: Vec<WorkspaceFileInfo>,
    /// The file the hub selected.
    pub path: String,
    /// Its text at the shown version.
    pub content: String,
    /// Which version is shown, or zero when the file has no version.
    pub version: i64,
    /// The shown version's diff from the one before it.
    pub diff: String,
    /// Every version, newest first.
    pub versions: Vec<WorkspaceVersionInfo>,
}

/// Reads a squad's shared workspace, one file, and its history.
///
/// `path` and `version` are the window's selection; an empty path asks the hub for the first file,
/// and a version of zero asks for the newest.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn shared_workspace(
    address: &str,
    squad: &str,
    path: &str,
    version: i64,
) -> Result<WorkspaceInfo> {
    let target = aerie_hub::http::Target::parse(address)?;
    let mut query = String::new();
    if !squad.is_empty() {
        query.push_str("?squad=");
        query.push_str(&squad.replace(' ', "%20"));
    }
    if !path.is_empty() {
        query.push_str(if query.is_empty() { "?" } else { "&" });
        query.push_str("path=");
        query.push_str(&path.replace(' ', "%20").replace('/', "%2F"));
    }
    if version > 0 {
        query.push_str(if query.is_empty() { "?" } else { "&" });
        query.push_str(&format!("version={version}"));
    }
    let request = get_request(
        &target,
        &format!("{}{query}", aerie_hub::shared_workspace::PATH),
        &[],
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the shared workspace: {e}")))?;
    Ok(workspace_in(&parsed))
}

/// One workspace out of the hub's answer.
fn workspace_in(value: &serde_json::Value) -> WorkspaceInfo {
    WorkspaceInfo {
        on: value["on"].as_bool().unwrap_or(false),
        message: value["message"].as_str().unwrap_or_default().to_owned(),
        files: value["files"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| WorkspaceFileInfo {
                        path: row["path"].as_str().unwrap_or_default().to_owned(),
                        version: row["version"].as_i64().unwrap_or(0),
                        author: row["author"].as_str().unwrap_or_default().to_owned(),
                        when: row["when"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        path: value["path"].as_str().unwrap_or_default().to_owned(),
        content: value["content"].as_str().unwrap_or_default().to_owned(),
        version: value["version"].as_i64().unwrap_or(0),
        diff: value["diff"].as_str().unwrap_or_default().to_owned(),
        versions: value["versions"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| WorkspaceVersionInfo {
                        version: row["version"].as_i64().unwrap_or(0),
                        author: row["author"].as_str().unwrap_or_default().to_owned(),
                        when: row["when"].as_str().unwrap_or_default().to_owned(),
                        diff: row["diff"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Saves one bot, and returns the list as it now stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot be
/// reached.
pub async fn save_bot(
    address: &str,
    name: &str,
    model: &str,
    instructions: &str,
    enabled: bool,
    rename_from: &str,
) -> Result<Vec<BotInfo>> {
    let body = serde_json::json!({
        "name": name,
        "model": model,
        "instructions": instructions,
        "enabled": enabled,
        "rename_from": rename_from,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the bot: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::BOTS,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the bot list: {e}")))?;
    Ok(bots_in(&parsed))
}

/// Reads what one bot may reach: its own vault, the installation's, and its teams'.
///
/// No value is in the answer, because the hub does not send one: an entry is a name, what it is for,
/// and which of the three vaults it lives in.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn vault(address: &str, bot: &str) -> Result<Vec<VaultEntry>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = if bot.is_empty() {
        aerie_hub::workspace::VAULT.to_owned()
    } else {
        format!(
            "{}?bot={}",
            aerie_hub::workspace::VAULT,
            bot.replace(' ', "%20")
        )
    };
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the vault answer: {e}")))?;
    Ok(parsed["entries"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| VaultEntry {
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    description: row["description"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default())
}

/// One team, as the settings page shows it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamInfo {
    /// The name a person sees and a change names.
    pub name: String,
    /// The slug a reference can carry.
    pub slug: String,
    /// Who is in it: a username and its status.
    pub members: Vec<(String, String)>,
    /// The invitations that still work: an identifier, the role, and when it stops working.
    pub invitations: Vec<(String, String, i64)>,
    /// The network the team lives on, when it has one.
    pub tailnet: String,
    /// The node members reach, when the team has recorded one.
    pub node: String,
    /// The name that node answers to.
    pub node_name: String,
    /// Who the node is shared with, and whether they accepted.
    pub shares: Vec<(String, bool)>,
    /// The role names this team can grant.
    pub roles: Vec<String>,
    /// The role bindings: the only place a permission exists.
    pub bindings: Vec<TeamBinding>,
}

/// One role binding as the team page draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamBinding {
    /// The binding identifier a revoke names.
    pub id: String,
    /// The person's name.
    pub member: String,
    /// The role name.
    pub role: String,
    /// `project`, `team`, or `machine`.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// The scope's name, as a person reads it.
    pub scope_name: String,
}

impl TeamInfo {
    /// The team's place on its own network, in the shape the network route reports it.
    #[must_use]
    pub fn network(&self) -> TeamNetwork {
        TeamNetwork {
            name: self.name.clone(),
            node: self.node.clone(),
            dns_name: self.node_name.clone(),
            shares: self.shares.clone(),
        }
    }
}

/// Reads the teams and who is in them.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn teams(address: &str) -> Result<Vec<TeamInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::workspace::TEAMS, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the team answer: {e}")))?;
    Ok(teams_in(&parsed))
}

/// One invitation as the hub issued it: the token, and the network key when the team has a tailnet.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IssuedInvitation {
    /// The link that joins the team. Shown once.
    pub token: String,
    /// The team's node on its own network, when it has one. The person who accepts reaches the team
    /// because that node has been shared with them (ADR 0041), not because the link carries a key.
    pub node: String,
    /// The node's fully-qualified name, which is what they paste.
    pub dns_name: String,
}

/// Authored values for the invitation and revocation actions, which name other fields.
///
/// They are separate functions rather than a struct with six optional strings, because each action
/// means a different thing by its arguments and a caller that passes the wrong one gets a refusal
/// naming the argument rather than a silently empty field.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn invite_to_team(
    address: &str,
    team: &str,
    role: &str,
) -> Result<(Vec<TeamInfo>, IssuedInvitation)> {
    post_team(
        address,
        &serde_json::json!({ "action": "invite", "team": team, "role": role }),
    )
    .await
}

/// Accepts an invitation as the account signed in here.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the token is not usable or the hub cannot be reached.
pub async fn accept_invitation(
    address: &str,
    token: &str,
) -> Result<(Vec<TeamInfo>, IssuedInvitation)> {
    post_team(
        address,
        &serde_json::json!({ "action": "accept", "token": token }),
    )
    .await
}

/// Takes an invitation back before it is used.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn revoke_invitation(
    address: &str,
    invitation: &str,
) -> Result<(Vec<TeamInfo>, IssuedInvitation)> {
    post_team(
        address,
        &serde_json::json!({ "action": "revoke", "invitation": invitation }),
    )
    .await
}

/// Sends one body to the teams route and reads the answer, with what an invitation issued.
async fn post_team(
    address: &str,
    body: &serde_json::Value,
) -> Result<(Vec<TeamInfo>, IssuedInvitation)> {
    let bytes = serde_json::to_vec(body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the team: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::TEAMS,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the team answer: {e}")))?;
    // A token comes back exactly once, from the change that made it, and is never in a listing.
    // A tailnet key comes with it when the team lives on a network, and is one-time for the same
    // reason: Tailscale holds the only copy after this.
    Ok((
        teams_in(&parsed),
        IssuedInvitation {
            token: parsed["invitation"]["token"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            node: parsed["tailnet"]["node"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            dns_name: parsed["tailnet"]["dns_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        },
    ))
}

/// The teams one answer holds.
fn teams_in(body: &serde_json::Value) -> Vec<TeamInfo> {
    body["teams"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| TeamInfo {
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    slug: row["slug"].as_str().unwrap_or_default().to_owned(),
                    members: row["members"]
                        .as_array()
                        .map(|members| {
                            members
                                .iter()
                                .map(|member| {
                                    (
                                        member["name"].as_str().unwrap_or_default().to_owned(),
                                        member["status"].as_str().unwrap_or_default().to_owned(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    tailnet: row["tailnet"].as_str().unwrap_or_default().to_owned(),
                    node: row["network"]["node"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    node_name: row["network"]["node"]["dns_name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    shares: row["network"]["shares"]
                        .as_array()
                        .map(|shares| {
                            shares
                                .iter()
                                .map(|share| {
                                    (
                                        share["email"].as_str().unwrap_or_default().to_owned(),
                                        share["accepted"].as_bool().unwrap_or(false),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    invitations: row["invitations"]
                        .as_array()
                        .map(|list| {
                            list.iter()
                                .map(|invitation| {
                                    (
                                        invitation["id"].as_str().unwrap_or_default().to_owned(),
                                        invitation["role"].as_str().unwrap_or_default().to_owned(),
                                        invitation["expires_at"].as_i64().unwrap_or(0),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    roles: row["roles"]
                        .as_array()
                        .map(|roles| {
                            roles
                                .iter()
                                .filter_map(|role| role.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    bindings: row["bindings"]
                        .as_array()
                        .map(|bindings| {
                            bindings
                                .iter()
                                .map(|binding| TeamBinding {
                                    id: binding["id"].as_str().unwrap_or_default().to_owned(),
                                    member: binding["member"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                    role: binding["role"].as_str().unwrap_or_default().to_owned(),
                                    scope_type: binding["scope_type"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                    scope_id: binding["scope_id"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                    scope_name: binding["scope_name"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reads one team's audit export: the team and project rows, with their chain fields.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn team_audit(address: &str, team: &str) -> Result<serde_json::Value> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("/window/team-audit?team={}", encode_query(team));
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the audit export: {e}")))
}

/// One change to a team, and the list as it now stands.
///
/// `action` is `create`, `add-member`, or `remove-member`. A create names the team in `name`; the
/// other two name an existing team in `team` and an account in `username`.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the change or cannot be reached.
pub async fn save_team(
    address: &str,
    action: &str,
    team: &str,
    username: &str,
    name: &str,
) -> Result<Vec<TeamInfo>> {
    post_team_change(
        address,
        &serde_json::json!({
            "action": action,
            "team": team,
            "username": username,
            "name": name,
        }),
    )
    .await
}

/// Grants one role to one member on the team scope.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn grant_team_role(
    address: &str,
    team: &str,
    member: &str,
    role: &str,
    scope: &str,
    scope_id: &str,
) -> Result<Vec<TeamInfo>> {
    post_team_change(
        address,
        &serde_json::json!({
            "action": "grant-role",
            "team": team,
            "username": member,
            "role": role,
            "scope": scope,
            "scope_id": scope_id,
        }),
    )
    .await
}

/// Revokes one role binding.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn revoke_team_role(address: &str, team: &str, binding: &str) -> Result<Vec<TeamInfo>> {
    post_team_change(
        address,
        &serde_json::json!({
            "action": "revoke-role",
            "team": team,
            "binding": binding,
        }),
    )
    .await
}

async fn post_team_change(address: &str, body: &serde_json::Value) -> Result<Vec<TeamInfo>> {
    let bytes = serde_json::to_vec(body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the team: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::TEAMS,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the team answer: {e}")))?;
    Ok(teams_in(&parsed))
}

/// One provider grant as the Teams page draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProviderGrantInfo {
    /// The identifier a revocation names.
    pub id: String,
    /// The provider it shares.
    pub provider: String,
    /// `team` or `member`.
    pub grantee_kind: String,
    /// The team's name or the person's username.
    pub grantee: String,
    /// The models it allows.
    pub models: Vec<String>,
    /// The purposes it allows; empty means every purpose.
    pub purposes: Vec<String>,
    /// Tokens per UTC day, when capped.
    pub tokens_per_day: Option<i64>,
    /// Tokens per month, when capped.
    pub tokens_per_month: Option<i64>,
    /// Micro-dollars per month, when capped.
    pub micros_per_month: Option<i64>,
    /// When it stops being usable.
    pub expires_at: i64,
    /// True once the owner took it back.
    pub revoked: bool,
    /// True when its expiry has passed.
    pub expired: bool,
    /// Tokens spent today against it.
    pub tokens_today: i64,
    /// Tokens spent this month against it.
    pub tokens_this_month: i64,
    /// Micro-dollars spent this month against it.
    pub micros_this_month: i64,
}

/// The grants, and the choices a new one offers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProviderGrantBoard {
    /// The owner's grants, newest first.
    pub grants: Vec<ProviderGrantInfo>,
    /// The enabled providers the owner can share.
    pub providers: Vec<String>,
    /// The teams they can share with.
    pub teams: Vec<String>,
    /// The active members they can share with.
    pub members: Vec<String>,
}

/// Reads the owner's provider grants and the options for a new one.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn provider_grants(address: &str) -> Result<ProviderGrantBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::provider_grants::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the grant board: {e}")))?;
    Ok(grant_board_in(&parsed))
}

/// Adds one grant from the window's form, and returns the board as it now stands.
///
/// The caps arrive as text because that is what a field holds. A value that is not a whole number
/// is refused here, naming the field, rather than sent as zero and read as "no cap".
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is not a number or the hub refuses.
#[allow(clippy::too_many_arguments)]
pub async fn create_provider_grant(
    address: &str,
    provider: &str,
    grantee_kind: &str,
    grantee: &str,
    models: &str,
    purposes: &str,
    tokens_per_day: &str,
    tokens_per_month: &str,
    micros_per_month: &str,
    days: &str,
) -> Result<ProviderGrantBoard> {
    let models: Vec<&str> = models
        .split(',')
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .collect();
    let purposes: Vec<&str> = purposes
        .split(',')
        .map(str::trim)
        .filter(|purpose| !purpose.is_empty())
        .collect();
    let body = serde_json::json!({
        "action": "grant",
        "provider": provider.trim(),
        "grantee_kind": grantee_kind.trim(),
        "grantee": grantee.trim(),
        "models": models,
        "purposes": purposes,
        "tokens_per_day": cap(tokens_per_day, "tokens per day")?,
        "tokens_per_month": cap(tokens_per_month, "tokens per month")?,
        "micros_per_month": cost_cap(micros_per_month)?,
        "days": days.trim().parse::<i64>().map_err(|_| {
            aerie_core::AerieError::Invalid(format!(
                "{:?} is not a number of days for the grant",
                days.trim()
            ))
        })?,
    });
    post_grant_board(address, &body).await
}

/// Revokes one grant, and returns the board as it now stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn revoke_provider_grant(address: &str, id: &str) -> Result<ProviderGrantBoard> {
    let body = serde_json::json!({ "action": "revoke", "grant": id });
    post_grant_board(address, &body).await
}

/// Sends one change and reads the board from its answer.
async fn post_grant_board(address: &str, body: &serde_json::Value) -> Result<ProviderGrantBoard> {
    let parsed = post_json(address, aerie_hub::provider_grants::PATH, body).await?;
    Ok(grant_board_in(&parsed))
}

/// One cost cap, in the dollars a person types, to the micro-dollars the store keeps.
fn cost_cap(text: &str) -> Result<Option<i64>> {
    let text = text.trim().replace(',', "");
    if text.is_empty() {
        return Ok(None);
    }
    let value = text.parse::<f64>().map_err(|_| {
        aerie_core::AerieError::Invalid(format!("{text:?} is not an amount of dollars per month"))
    })?;
    if value < 0.0 || !value.is_finite() {
        return Err(aerie_core::AerieError::Invalid(
            "a cost cap cannot be negative".to_owned(),
        ));
    }
    let micros = (value * 1_000_000.0).round();
    if micros == 0.0 {
        return Ok(None);
    }
    Ok(Some(micros.min(i64::MAX as f64) as i64))
}

/// One cap field: empty is no cap, a positive whole number is the cap.
fn cap(text: &str, label: &str) -> Result<Option<i64>> {
    let text = text.trim().replace('_', "");
    if text.is_empty() {
        return Ok(None);
    }
    let value = text.parse::<i64>().map_err(|_| {
        aerie_core::AerieError::Invalid(format!("{text:?} is not a number of {label}"))
    })?;
    if value < 0 {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{label} cannot be negative"
        )));
    }
    Ok((value > 0).then_some(value))
}

/// The board one hub answer holds.
fn grant_board_in(body: &serde_json::Value) -> ProviderGrantBoard {
    ProviderGrantBoard {
        grants: body["grants"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| ProviderGrantInfo {
                        id: row["id"].as_str().unwrap_or_default().to_owned(),
                        provider: row["provider"].as_str().unwrap_or_default().to_owned(),
                        grantee_kind: row["grantee_kind"].as_str().unwrap_or_default().to_owned(),
                        grantee: row["grantee"].as_str().unwrap_or_default().to_owned(),
                        models: strings(&row["models"]),
                        purposes: strings(&row["purposes"]),
                        tokens_per_day: row["tokens_per_day"].as_i64(),
                        tokens_per_month: row["tokens_per_month"].as_i64(),
                        micros_per_month: row["micros_per_month"].as_i64(),
                        expires_at: row["expires_at"].as_i64().unwrap_or(0),
                        revoked: row["revoked"].as_bool().unwrap_or(false),
                        expired: row["expired"].as_bool().unwrap_or(false),
                        tokens_today: row["usage"]["tokens_today"].as_i64().unwrap_or(0),
                        tokens_this_month: row["usage"]["tokens_this_month"].as_i64().unwrap_or(0),
                        micros_this_month: row["usage"]["micros_this_month"].as_i64().unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        providers: strings(&body["providers"]),
        teams: strings(&body["teams"]),
        members: strings(&body["members"]),
    }
}

/// One JSON array of names.
fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// One access request as the Teams page draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccessRequestInfo {
    /// The identifier an answer names.
    pub id: String,
    /// Who asked.
    pub requester: String,
    /// Who was asked.
    pub target: String,
    /// `provider`, `machine`, `project`, or `resource`.
    pub kind: String,
    /// The scope's type and identifier.
    pub scope_type: String,
    /// The scope's identifier.
    pub scope_id: String,
    /// One line naming what is needed.
    pub summary: String,
    /// Why it is needed.
    pub reason: String,
    /// The task or conversation it belongs to.
    pub task: String,
    /// The provider's name, or empty.
    pub provider: String,
    /// The models asked for.
    pub models: Vec<String>,
    /// The purposes asked for.
    pub purposes: Vec<String>,
    /// `open`, `allowed`, `denied`, or `expired`.
    pub state: String,
    /// The decision, or empty while open.
    pub decision: String,
    /// `once`, `task`, `project`, `standing`, or empty.
    pub decision_scope: String,
    /// Tokens per day an allowance carries.
    pub tokens_per_day: Option<i64>,
    /// Micro-dollars per month an allowance carries.
    pub micros_per_month: Option<i64>,
    /// When an allowance stops.
    pub decision_expires_at: Option<i64>,
    /// The provider grant an allowance created.
    pub grant_id: String,
    /// When the question stops waiting.
    pub expires_at: i64,
    /// When it was asked.
    pub created_at: i64,
    /// True when the request was made to this account, so it can be answered here.
    pub asked_of_me: bool,
    /// True when its waiting period has passed.
    pub expired: bool,
}

/// Reads the access requests this account asked for or was asked.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn access_requests(address: &str) -> Result<Vec<AccessRequestInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::collaboration::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the access requests: {e}")))?;
    Ok(access_requests_in(&parsed))
}

/// Answers one request, and returns the list as it now stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a cap or a lifetime is not a number, or when the hub
/// refuses the answer.
pub async fn answer_access_request(
    address: &str,
    id: &str,
    decision: &str,
    tokens_per_day: &str,
    micros_per_month: &str,
    days: &str,
) -> Result<Vec<AccessRequestInfo>> {
    let days = days.trim();
    let body = serde_json::json!({
        "action": "answer",
        "request": id,
        "decision": decision,
        "tokens_per_day": cap(tokens_per_day, "tokens per day")?,
        "micros_per_month": cost_cap(micros_per_month)?,
        "days": if days.is_empty() {
            None
        } else {
            Some(days.parse::<i64>().map_err(|_| {
                aerie_core::AerieError::Invalid(format!(
                    "{days:?} is not a number of days for the allowance"
                ))
            })?)
        },
    });
    let parsed = post_json(address, aerie_hub::collaboration::PATH, &body).await?;
    Ok(access_requests_in(&parsed))
}

/// The requests one hub answer holds.
fn access_requests_in(body: &serde_json::Value) -> Vec<AccessRequestInfo> {
    body["requests"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| AccessRequestInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    requester: row["requester"].as_str().unwrap_or_default().to_owned(),
                    target: row["target"].as_str().unwrap_or_default().to_owned(),
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    scope_type: row["scope_type"].as_str().unwrap_or_default().to_owned(),
                    scope_id: row["scope_id"].as_str().unwrap_or_default().to_owned(),
                    summary: row["summary"].as_str().unwrap_or_default().to_owned(),
                    reason: row["reason"].as_str().unwrap_or_default().to_owned(),
                    task: row["task"].as_str().unwrap_or_default().to_owned(),
                    provider: row["provider"].as_str().unwrap_or_default().to_owned(),
                    models: strings(&row["models"]),
                    purposes: strings(&row["purposes"]),
                    state: row["state"].as_str().unwrap_or_default().to_owned(),
                    decision: row["decision"].as_str().unwrap_or_default().to_owned(),
                    decision_scope: row["decision_scope"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    tokens_per_day: row["tokens_per_day"].as_i64(),
                    micros_per_month: row["micros_per_month"].as_i64(),
                    decision_expires_at: row["decision_expires_at"].as_i64(),
                    grant_id: row["grant_id"].as_str().unwrap_or_default().to_owned(),
                    expires_at: row["expires_at"].as_i64().unwrap_or(0),
                    created_at: row["created_at"].as_i64().unwrap_or(0),
                    asked_of_me: row["asked_of_me"].as_bool().unwrap_or(false),
                    expired: row["expired"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One connector as the window draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConnectorInfo {
    /// The name a tool argument uses.
    pub name: String,
    /// The adapter kind.
    pub kind: String,
    /// A SQL transport's one read statement.
    pub statement: String,
    /// An SMTP or IMAP transport's login name.
    pub login: String,
    /// What it is scoped to.
    pub scope_kind: String,
    /// The name of that scope.
    pub scope_id: String,
    /// The one host.
    pub host: String,
    /// The one port.
    pub port: u16,
    /// The path prefixes it may reach.
    pub path_prefixes: Vec<String>,
    /// The path template.
    pub template: String,
    /// The named operations the adapter declares.
    pub operations: Vec<String>,
    /// Whether a read credential is set.
    pub read_credential: bool,
    /// Whether a write credential is set.
    pub write_credential: bool,
    /// Whether it may reach a private address.
    pub allow_private: bool,
    /// Whether a delete may run through it.
    pub allow_delete: bool,
    /// Writes allowed per window.
    pub rate_limit: i64,
    /// The window, in seconds.
    pub rate_window: i64,
    /// Whether it may be used at all.
    pub enabled: bool,
}

/// One deny-list row.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DenyInfo {
    /// `host`, `path`, `organization`, `project`, `repository`, or `mailbox`.
    pub kind: String,
    /// The value.
    pub value: String,
    /// Why it is denied.
    pub note: String,
}

/// The connectors, the deny list, and the scopes a form offers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConnectorBoard {
    /// Whether the usage profile draws this surface.
    pub on: bool,
    /// True when the profile hides connectors; the hub returns no rows and refuses writes.
    pub hidden: bool,
    /// The hub's sentence about the hidden state, or empty.
    pub message: String,
    /// Every connector.
    pub connectors: Vec<ConnectorInfo>,
    /// Every denied value.
    pub denies: Vec<DenyInfo>,
    /// The built-in adapter preset identifiers.
    pub presets: Vec<String>,
    /// The scope kinds.
    pub scopes: Vec<String>,
}

/// Reads the connectors and the deny list.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn connectors(address: &str) -> Result<ConnectorBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::connectors::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the connectors: {e}")))?;
    Ok(connector_board_in(&parsed))
}

/// Adds one connector, and returns the board as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is missing or the hub refuses.
#[allow(clippy::too_many_arguments)]
pub async fn add_connector(
    address: &str,
    name: &str,
    scope_kind: &str,
    scope_id: &str,
    host: &str,
    port: &str,
    path: &str,
    template: &str,
    preset: &str,
    transport: &str,
    statement: &str,
    login: &str,
    credential: &str,
    write_credential: &str,
    allow_private: bool,
    allow_delete: bool,
) -> Result<ConnectorBoard> {
    let port = if port.trim().is_empty() {
        0
    } else {
        port.trim().parse::<u16>().map_err(|_| {
            aerie_core::AerieError::Invalid(format!("{:?} is not a port", port.trim()))
        })?
    };
    let body = serde_json::json!({
        "action": "add",
        "preset": preset.trim(),
        "name": name.trim(),
        "transport": transport.trim(),
        "scope_kind": scope_kind.trim(),
        "scope_id": scope_id.trim(),
        "host": host.trim(),
        "port": port,
        "statement": statement.trim(),
        "login": login.trim(),
        "path_prefixes": [path.trim()],
        "template": template.trim(),
        "credential": credential.trim(),
        "write_credential": write_credential.trim(),
        "allow_private": allow_private,
        "allow_delete": allow_delete,
        "rate_limit": 30,
        "rate_window": 60,
    });
    post_json(address, aerie_hub::connectors::PATH, &body).await?;
    connectors(address).await
}

/// Assigns one bot to one connector, and returns the board as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses.
pub async fn assign_connector(
    address: &str,
    connector: &str,
    bot: &str,
    write: bool,
) -> Result<ConnectorBoard> {
    let body = serde_json::json!({
        "action": "assign",
        "connector": connector.trim(),
        "bot": bot.trim(),
        "write": write,
    });
    post_json(address, aerie_hub::connectors::PATH, &body).await?;
    connectors(address).await
}

/// Adds one deny-list value, and returns the board as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the kind or the value.
pub async fn deny_connector(
    address: &str,
    kind: &str,
    value: &str,
    note: &str,
) -> Result<ConnectorBoard> {
    let body = serde_json::json!({
        "action": "deny",
        "kind": kind.trim(),
        "value": value.trim(),
        "note": note.trim(),
    });
    post_json(address, aerie_hub::connectors::PATH, &body).await?;
    connectors(address).await
}

/// The connectors one answer holds.
fn connector_board_in(body: &serde_json::Value) -> ConnectorBoard {
    let connectors = body["connectors"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| ConnectorInfo {
                    name: row["name"].as_str().unwrap_or_default().to_owned(),
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    statement: row["statement"].as_str().unwrap_or_default().to_owned(),
                    login: row["login"].as_str().unwrap_or_default().to_owned(),
                    scope_kind: row["scope_kind"].as_str().unwrap_or_default().to_owned(),
                    scope_id: row["scope_id"].as_str().unwrap_or_default().to_owned(),
                    host: row["host"].as_str().unwrap_or_default().to_owned(),
                    port: u16::try_from(row["port"].as_u64().unwrap_or_default())
                        .unwrap_or_default(),
                    path_prefixes: strings(&row["path_prefixes"]),
                    template: row["template"].as_str().unwrap_or_default().to_owned(),
                    operations: row["operations"]
                        .as_array()
                        .map(|operations| {
                            operations
                                .iter()
                                .filter_map(|operation| operation["name"].as_str())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    read_credential: row["read_credential"].as_bool().unwrap_or(false),
                    write_credential: row["write_credential"].as_bool().unwrap_or(false),
                    allow_private: row["allow_private"].as_bool().unwrap_or(false),
                    allow_delete: row["allow_delete"].as_bool().unwrap_or(false),
                    rate_limit: row["rate_limit"].as_i64().unwrap_or(0),
                    rate_window: row["rate_window"].as_i64().unwrap_or(0),
                    enabled: row["enabled"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    let denies = body["denies"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| DenyInfo {
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    value: row["value"].as_str().unwrap_or_default().to_owned(),
                    note: row["note"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    let presets = body["presets"]
        .as_array()
        .map(|presets| {
            presets
                .iter()
                .filter_map(|preset| preset["id"].as_str())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    ConnectorBoard {
        on: body["on"].as_bool().unwrap_or(true),
        hidden: body["hidden"].as_bool().unwrap_or(false),
        message: body["message"].as_str().unwrap_or_default().to_owned(),
        connectors,
        denies,
        presets,
        scopes: strings(&body["scopes"]),
    }
}

/// One event in a task's timeline.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HandoffEventInfo {
    /// When it happened, in Unix seconds.
    pub at: i64,
    /// `created`, `handoff`, `reassigned`, or `state`.
    pub kind: String,
    /// One line a person reads.
    pub detail: String,
}

/// One handoff record, as the window reads it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HandoffInfo {
    /// Who handed it over.
    pub from: String,
    /// Who received it.
    pub to: String,
    /// What it is about.
    pub scope: String,
    /// The one next action.
    pub next_action: String,
    /// Where the rest is.
    pub transcript_ref: String,
    /// When it was recorded.
    pub created_at: i64,
}

/// A task's handoffs and timeline.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HandoffBoard {
    /// The records, oldest first.
    pub handoffs: Vec<HandoffInfo>,
    /// Every event, in time order.
    pub timeline: Vec<HandoffEventInfo>,
}

/// Reads one task's handoffs and timeline.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn handoffs(address: &str, task: &str) -> Result<HandoffBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let path = format!("{}?task={}", aerie_hub::handoffs::PATH, encode_query(task));
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the handoffs: {e}")))?;
    Ok(handoff_board_in(&parsed))
}

/// Records one handoff and returns the task's timeline as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses, which is also how a handoff to a bot
/// outside the task's squad is reported.
#[allow(clippy::too_many_arguments)]
pub async fn record_handoff(
    address: &str,
    task: &str,
    from: &str,
    to: &str,
    scope: &str,
    next_action: &str,
    transcript_ref: &str,
    files: &str,
    commands: &str,
    questions: &str,
    blockers: &str,
) -> Result<HandoffBoard> {
    let list = |text: &str| -> Vec<String> {
        text.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let body = serde_json::json!({
        "task": task,
        "from": from.trim(),
        "to": to.trim(),
        "scope": scope.trim(),
        "state": {},
        "files": list(files),
        "commands": list(commands),
        "questions": list(questions),
        "blockers": list(blockers),
        "next_action": next_action.trim(),
        "transcript_ref": transcript_ref.trim(),
    });
    post_json(address, aerie_hub::handoffs::PATH, &body).await?;
    handoffs(address, task).await
}

/// The records and events one handoff answer holds.
fn handoff_board_in(body: &serde_json::Value) -> HandoffBoard {
    let handoffs = body["handoffs"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| HandoffInfo {
                    from: row["from"].as_str().unwrap_or_default().to_owned(),
                    to: row["to"].as_str().unwrap_or_default().to_owned(),
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                    next_action: row["next_action"].as_str().unwrap_or_default().to_owned(),
                    transcript_ref: row["transcript_ref"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    created_at: row["created_at"].as_i64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let timeline = body["timeline"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| HandoffEventInfo {
                    at: row["at"].as_i64().unwrap_or(0),
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    detail: row["detail"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    HandoffBoard { handoffs, timeline }
}

/// One deferred task as the window draws it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeferredInfo {
    /// The identifier an action names.
    pub id: String,
    /// The kind of light work.
    pub kind: String,
    /// What was queued.
    pub prompt: String,
    /// When it is due, for `by_time`.
    pub by_time: Option<i64>,
    /// The ceiling in micro-units, or zero.
    pub cost_ceiling_micros: i64,
    /// `queued`, `running`, `done`, `failed`, `cancelled`, or `promoted`.
    pub state: String,
    /// The answer, when it is done.
    pub output: String,
    /// Why it failed.
    pub error: String,
    /// The provider that answered.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// Tokens it spent.
    pub tokens: i64,
    /// What it cost, in micro-units.
    pub cost_micros: i64,
}

/// The hours in which paid deferred work may run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeferredWindowInfo {
    /// Minutes from midnight the window opens.
    pub start: i64,
    /// Minutes from midnight it closes.
    pub end: i64,
    /// The IANA zone the minutes are in.
    pub timezone: String,
}

/// The deferred queue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeferredBoard {
    /// Every task, newest first.
    pub tasks: Vec<DeferredInfo>,
    /// The configured paid-work window, or `None` when every hour is closed.
    pub window: Option<DeferredWindowInfo>,
}

/// Reads the deferred queue.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn deferred(address: &str) -> Result<DeferredBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::deferred_panel::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the deferred queue: {e}")))?;
    Ok(deferred_board_in(&parsed))
}

/// Promotes, cancels, or removes one task, and returns the queue as it then stands.
///
/// A promotion may run the task, so this waits for the model. The caller runs it off the interface
/// thread for that reason.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses.
pub async fn deferred_action(address: &str, action: &str, id: &str) -> Result<DeferredBoard> {
    let body = serde_json::json!({ "action": action, "id": id });
    let parsed = post_json(address, aerie_hub::deferred_panel::PATH, &body).await?;
    Ok(deferred_board_in(&parsed))
}

/// Sets or clears the hours paid deferred work may run.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn deferred_window(address: &str, window: &str, timezone: &str) -> Result<DeferredBoard> {
    let body = serde_json::json!({
        "action": "window",
        "window": window,
        "timezone": timezone,
    });
    let parsed = post_json(address, aerie_hub::deferred_panel::PATH, &body).await?;
    Ok(deferred_board_in(&parsed))
}

/// The tasks one deferred answer holds.
fn deferred_board_in(body: &serde_json::Value) -> DeferredBoard {
    let tasks = body["tasks"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| DeferredInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    prompt: row["prompt"].as_str().unwrap_or_default().to_owned(),
                    by_time: row["by_time"].as_i64(),
                    cost_ceiling_micros: row["cost_ceiling_micros"].as_i64().unwrap_or(0),
                    state: row["state"].as_str().unwrap_or_default().to_owned(),
                    output: row["output"].as_str().unwrap_or_default().to_owned(),
                    error: row["error"].as_str().unwrap_or_default().to_owned(),
                    provider: row["provider"].as_str().unwrap_or_default().to_owned(),
                    model: row["model"].as_str().unwrap_or_default().to_owned(),
                    tokens: row["tokens"].as_i64().unwrap_or(0),
                    cost_micros: row["cost_micros"].as_i64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let window = body["window"].as_object().and_then(|row| {
        Some(DeferredWindowInfo {
            start: row.get("start")?.as_i64()?,
            end: row.get("end")?.as_i64()?,
            timezone: row.get("timezone")?.as_str()?.to_owned(),
        })
    });
    DeferredBoard { tasks, window }
}

/// One memory entry as the window draws it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryEntryInfo {
    /// The identifier a change names.
    pub id: String,
    /// What is remembered.
    pub text: String,
    /// `fact`, `preference`, `procedure`, `decision`, or `lesson`.
    pub kind: String,
    /// `user`, `workspace`, `squad`, `machine`, or `conversation`.
    pub scope: String,
    /// What the scope names; a change sends it back with the id.
    pub scope_key: String,
    /// Where the claim came from, or empty.
    pub source: String,
    /// Who wrote it.
    pub author: String,
    /// Zero to one.
    pub confidence: f64,
    /// When it was written.
    pub created_at: i64,
    /// When it stops being true, if it does.
    pub expires_at: Option<i64>,
    /// True when it is shown first.
    pub pinned: bool,
    /// The model that embedded it, or empty.
    pub embedding_model: String,
    /// True when a person shared it with paired hubs.
    pub shared: bool,
    /// The peer's fingerprint when it was imported, or empty when it was written here.
    pub origin_peer: String,
}

/// The memory entries, and the kinds and scopes a form offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryBoard {
    /// The live entries, pinned first.
    pub entries: Vec<MemoryEntryInfo>,
    /// Every kind an entry may have.
    pub kinds: Vec<String>,
    /// Every scope an entry may belong to.
    pub scopes: Vec<String>,
}

/// Reads the memory entries matching the query's words.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn memories(address: &str, query: &str) -> Result<MemoryBoard> {
    let query = query.trim();
    let path = if query.is_empty() {
        aerie_hub::memory_panel::PATH.to_owned()
    } else {
        format!(
            "{}?text={}",
            aerie_hub::memory_panel::PATH,
            encode_query(query)
        )
    };
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, &path, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the memory: {e}")))?;
    Ok(memory_board_in(&parsed))
}

/// Adds one memory entry, and returns the board as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is missing or the hub refuses.
#[allow(clippy::too_many_arguments)]
pub async fn add_memory(
    address: &str,
    text: &str,
    kind: &str,
    scope: &str,
    scope_key: &str,
    source: &str,
    days: &str,
) -> Result<MemoryBoard> {
    let days = days.trim();
    let body = serde_json::json!({
        "action": "add",
        "text": text,
        "kind": kind,
        "scope": scope,
        "scope_key": scope_key,
        "source": source,
        "days": if days.is_empty() {
            None
        } else {
            Some(days.parse::<i64>().map_err(|_| {
                aerie_core::AerieError::Invalid(format!(
                    "{days:?} is not a number of days for the memory"
                ))
            })?)
        },
    });
    post_memory(address, &body).await
}

/// Pins, unpins, edits, or forgets one entry, and returns the board as it then stands.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses.
pub async fn change_memory(
    address: &str,
    action: &str,
    id: &str,
    scope_key: &str,
    text: &str,
) -> Result<MemoryBoard> {
    let body = serde_json::json!({
        "action": action,
        "id": id,
        "scope_key": scope_key,
        "text": text,
    });
    post_memory(address, &body).await
}

/// Sends one memory change and reads the board from its answer.
async fn post_memory(address: &str, body: &serde_json::Value) -> Result<MemoryBoard> {
    let parsed = post_json(address, aerie_hub::memory_panel::PATH, body).await?;
    Ok(memory_board_in(&parsed))
}

/// Posts one JSON body to a hub path and returns the parsed answer.
///
/// Every team and memory form sends the same way: a JSON body, no key, the hub's refusal read by
/// name. One helper is what keeps those paths from each having their own copy of the request.
async fn post_json(
    address: &str,
    path: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value> {
    let bytes = serde_json::to_vec(body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the body: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(&target, path, &[], "application/json", &bytes)?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the answer: {e}")))
}

/// The entries and the form's choices one memory answer holds.
fn memory_board_in(body: &serde_json::Value) -> MemoryBoard {
    let entries = body["entries"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| MemoryEntryInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    text: row["text"].as_str().unwrap_or_default().to_owned(),
                    kind: row["kind"].as_str().unwrap_or_default().to_owned(),
                    scope: row["scope"].as_str().unwrap_or_default().to_owned(),
                    scope_key: row["scope_key"].as_str().unwrap_or_default().to_owned(),
                    source: row["source"].as_str().unwrap_or_default().to_owned(),
                    author: row["author"].as_str().unwrap_or_default().to_owned(),
                    confidence: row["confidence"].as_f64().unwrap_or(0.0),
                    created_at: row["created_at"].as_i64().unwrap_or(0),
                    expires_at: row["expires_at"].as_i64(),
                    pinned: row["pinned"].as_bool().unwrap_or(false),
                    embedding_model: row["embedding_model"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    shared: row["shared"].as_bool().unwrap_or(false),
                    origin_peer: row["origin_peer"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    MemoryBoard {
        entries,
        kinds: strings(&body["kinds"]),
        scopes: strings(&body["scopes"]),
    }
}

/// One review assignment waiting for this account.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReviewAssignmentInfo {
    /// The assignment an answer names.
    pub id: String,
    /// The project's name.
    pub project: String,
    /// The job under review.
    pub job: String,
    /// The role the assignment was made under.
    pub role: String,
    /// When it is due, if it is.
    pub due_at: Option<i64>,
    /// True when its due time has passed.
    pub overdue: bool,
    /// `assigned`, `approved`, or `changes_requested`.
    pub state: String,
}

/// Reads the review assignments waiting for this account.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn reviews(address: &str) -> Result<Vec<ReviewAssignmentInfo>> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::reviews::PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the reviews: {e}")))?;
    Ok(review_assignments_in(&parsed))
}

/// Decides one assignment, and returns the waiting list as it then stands.
///
/// An approval cites the hash of the evidence that was read; the hub refuses one that names none,
/// which is why the field is not optional here.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses the decision.
pub async fn decide_review(
    address: &str,
    assignment: &str,
    decision: &str,
    evidence: &str,
) -> Result<Vec<ReviewAssignmentInfo>> {
    let body = serde_json::json!({
        "assignment": assignment,
        "decision": decision,
        "evidence": evidence.trim(),
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the decision: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::reviews::PATH,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the reviews: {e}")))?;
    Ok(review_assignments_in(&parsed))
}

/// The assignments one review answer holds.
fn review_assignments_in(body: &serde_json::Value) -> Vec<ReviewAssignmentInfo> {
    body["assignments"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| ReviewAssignmentInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    project: row["project"].as_str().unwrap_or_default().to_owned(),
                    job: row["job"].as_str().unwrap_or_default().to_owned(),
                    role: row["role"].as_str().unwrap_or_default().to_owned(),
                    due_at: row["due_at"].as_i64(),
                    overdue: row["overdue"].as_bool().unwrap_or(false),
                    state: row["state"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One provider token this hub holds for a paired installation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PeerTokenInfo {
    /// The provider's name where it lives.
    pub provider: String,
    /// The peer's signing-key fingerprint.
    pub peer: String,
    /// The models the token allows.
    pub models: Vec<String>,
    /// The purposes it allows; empty allows every purpose.
    pub purposes: Vec<String>,
    /// When it stops being usable.
    pub expires_at: i64,
    /// The grant on the paying hub.
    pub grant: String,
}

/// One paired peer the ask form offers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PairedPeerInfo {
    /// The peer's local identifier.
    pub id: String,
    /// Its signing-key fingerprint, which is what an ask names.
    pub fingerprint: String,
    /// Where it is reached.
    pub endpoint: String,
}

/// The tokens this hub holds, and the peers it may ask.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PeerTokenBoard {
    /// The active tokens, newest first.
    pub tokens: Vec<PeerTokenInfo>,
    /// The peers still paired.
    pub peers: Vec<PairedPeerInfo>,
}

/// Reads the provider tokens this hub holds and the peers it may ask.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn peer_tokens(address: &str) -> Result<PeerTokenBoard> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::collaboration::PEER_PATH, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the peer tokens: {e}")))?;
    Ok(peer_tokens_in(&parsed))
}

/// Asks one peer for a provider, and returns the board as it now stands.
///
/// The request travels while this thread waits, and the peer's owner answers it there; the token
/// arrives later over the signed channel, so a board read straight after the ask need not list it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when a field is missing or the hub refuses.
#[allow(clippy::too_many_arguments)]
pub async fn ask_peer(
    address: &str,
    peer: &str,
    provider: &str,
    models: &str,
    purposes: &str,
    summary: &str,
    why: &str,
    days: &str,
) -> Result<PeerTokenBoard> {
    let models: Vec<&str> = models
        .split(',')
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .collect();
    let purposes: Vec<&str> = purposes
        .split(',')
        .map(str::trim)
        .filter(|purpose| !purpose.is_empty())
        .collect();
    let body = serde_json::json!({
        "peer": peer.trim(),
        "provider": provider.trim(),
        "models": models,
        "purposes": purposes,
        "summary": summary.trim(),
        "reason": why.trim(),
        "expires_in": days
            .trim()
            .parse::<i64>()
            .map_err(|_| {
                aerie_core::AerieError::Invalid(format!(
                    "{:?} is not a number of days for the request",
                    days.trim()
                ))
            })?
            .saturating_mul(86_400),
    });
    post_json(address, aerie_hub::collaboration::PEER_PATH, &body).await?;
    peer_tokens(address).await
}

/// The tokens and peers one peer-request answer holds.
fn peer_tokens_in(body: &serde_json::Value) -> PeerTokenBoard {
    let tokens = body["tokens"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| PeerTokenInfo {
                    provider: row["provider"].as_str().unwrap_or_default().to_owned(),
                    peer: row["peer"].as_str().unwrap_or_default().to_owned(),
                    models: strings(&row["models"]),
                    purposes: strings(&row["purposes"]),
                    expires_at: row["expires_at"].as_i64().unwrap_or(0),
                    grant: row["grant"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    let peers = body["peers"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| PairedPeerInfo {
                    id: row["id"].as_str().unwrap_or_default().to_owned(),
                    fingerprint: row["fingerprint"].as_str().unwrap_or_default().to_owned(),
                    endpoint: row["endpoint"].as_str().unwrap_or_default().to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    PeerTokenBoard { tokens, peers }
}

#[cfg(test)]
mod limits_tests {
    use super::*;

    #[test]
    fn a_limits_answer_is_read_into_bots_squads_and_the_catalogue() {
        let body = serde_json::json!({
            "bots": [{
                "id": "bot-1",
                "name": "Aerie",
                "squad": "squad-1",
                "daily_tokens": 200000,
                "monthly_cost_micros": 5000000,
                "spent_today_tokens": 40,
                "spent_month_micros": 7,
                "projects": ["Work", "Personal"],
                "tools": ["board_list", "read_messages"],
            }],
            "squads": [{
                "id": "squad-1",
                "name": "Team",
                "daily_tokens": 800000,
                "monthly_cost_micros": 20000000,
                "spent_today_tokens": 100,
                "spent_month_micros": 50,
            }],
            "tools": ["board_list", "read_messages", "run"],
            "meaning": "Zero tokens or micro-units means no cap.",
        });
        let board = limits_of(&body);
        assert_eq!(board.bots[0].name, "Aerie");
        assert_eq!(board.bots[0].daily_tokens, 200000);
        assert_eq!(board.bots[0].spent_today_tokens, 40);
        assert_eq!(board.bots[0].projects, vec!["Work", "Personal"]);
        assert_eq!(board.bots[0].tools, vec!["board_list", "read_messages"]);
        assert_eq!(board.squads[0].name, "Team");
        assert_eq!(board.squads[0].spent_month_micros, 50);
        assert_eq!(board.tools.len(), 3);
        assert!(board.meaning.contains("no cap"));
    }

    #[test]
    fn an_empty_answer_is_an_empty_board_rather_than_a_panic() {
        let board = limits_of(&serde_json::json!({}));
        assert!(board.bots.is_empty());
        assert!(board.squads.is_empty());
        assert!(board.tools.is_empty());
        assert!(board.meaning.is_empty());
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    #[test]
    fn a_providers_own_error_shape_is_read_by_name() {
        // This is what a FastAPI model server answers for a path it does not serve, and printing it
        // raw is what left a person with nothing to act on.
        assert_eq!(reason(br#"{"detail": "Not Found"}"#), "Not Found");
        assert_eq!(reason(br#"{"message":"slow down"}"#), "slow down");
        assert_eq!(reason(br#"{"error": {"message": "bad key"}}"#), "bad key");
        assert_eq!(reason(br#"{"error": "plain"}"#), "plain");
    }

    #[test]
    fn a_body_that_is_not_a_sentence_is_shown_bounded() {
        let html = format!("<html>{}</html>", "x".repeat(1000));
        let shown = reason(html.as_bytes());
        assert!(shown.len() < 260, "a body was shown whole: {}", shown.len());
        assert!(shown.ends_with('…'));
    }

    #[test]
    fn a_404_says_what_a_base_url_usually_looks_like() {
        let said = refusal(404, br#"{"detail": "Not Found"}"#);
        assert!(said.contains("404"), "{said}");
        assert!(said.contains("Not Found"), "{said}");
        assert!(said.contains("/v1"), "{said}");
    }

    #[test]
    fn a_failed_tool_turn_keeps_its_reason_without_blaming_the_key() {
        let said = refusal(403, br#"{"error":{"message":"tool budget exhausted"}}"#);
        assert!(said.contains("tool budget exhausted"), "{said}");
        assert!(!said.contains("API key"), "{said}");
    }

    #[test]
    fn a_refused_credential_points_at_the_key() {
        let said = refusal(401, br#"{"error": {"message": "invalid api key"}}"#);
        assert!(said.contains("401"), "{said}");
        assert!(said.contains("Settings"), "{said}");
    }
}

/// The network this installation is on, as the window reads it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkInfo {
    /// True once a credential has been recorded, which is what lets a code be minted.
    pub configured: bool,
    /// The OAuth client identifier, which is safe to show. The secret is never here.
    pub client_id: String,
    /// The tailnet's MagicDNS suffix, or empty before one is recorded.
    pub dns_name: String,
    /// The label this machine was given. Ours to choose.
    pub label: String,
    /// The label and the suffix, or empty when there is no suffix yet.
    pub device_name: String,
}

/// One team's place on the network: the node it shares and who it has been shared with.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamNetwork {
    /// The team's name.
    pub name: String,
    /// The node members reach, when the team has recorded one.
    pub node: String,
    /// The name that node answers to.
    pub dns_name: String,
    /// The members the node has been shared with, and whether they accepted.
    pub shares: Vec<(String, bool)>,
}

/// Reads the network: what is configured, the name of this machine, and each team's tag.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the hub refuses or cannot be reached.
pub async fn network(address: &str) -> Result<(NetworkInfo, Vec<TeamNetwork>)> {
    let target = aerie_hub::http::Target::parse(address)?;
    let request = get_request(&target, aerie_hub::workspace::NETWORK, &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(reason(&answer.body)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the network answer: {e}")))?;
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
    let info = NetworkInfo {
        configured: parsed["configured"].as_bool().unwrap_or(false),
        client_id: text(&parsed["client_id"]),
        dns_name: text(&parsed["dns_name"]),
        label: text(&parsed["label"]),
        device_name: text(&parsed["device_name"]),
    };
    Ok((info, network_teams_in(&parsed)))
}

/// Reads every team's place on the network out of a network answer.
fn network_teams_in(parsed: &serde_json::Value) -> Vec<TeamNetwork> {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
    parsed["teams"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| TeamNetwork {
                    name: text(&row["name"]),
                    node: text(&row["node"]["id"]),
                    dns_name: text(&row["node"]["dns_name"]),
                    shares: row["shares"]
                        .as_array()
                        .map(|shares| {
                            shares
                                .iter()
                                .map(|share| {
                                    (
                                        text(&share["email"]),
                                        share["accepted"].as_bool().unwrap_or(false),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the machine list out of a network answer.
fn machines_in(parsed: &serde_json::Value) -> Vec<Machine> {
    let text =
        |value: &serde_json::Value, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    parsed["machines"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| Machine {
                    id: text(row, "id"),
                    node_id: text(row, "node_id"),
                    hostname: text(row, "hostname"),
                    fqdn: text(row, "fqdn"),
                    os: text(row, "os"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A join code, and the network it joins.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JoinCode {
    /// The code itself, shown once.
    pub key: String,
    /// When it stops working.
    pub expires_at: i64,
    /// The network it belongs to.
    pub dns_name: String,
}

/// One change to the network, and whatever it issued.
///
/// `action` is `configure`, `join`, `team-node`, `share`, `discover`, or `code`. The body fields are
/// named for the action: `configure` takes the credential and a suffix; `join` takes a code;
/// `team-node` takes a team, the node's identifier, and its name; `share` takes a team and the email it
/// is shared with; `discover` and `code` take nothing but the stored credential.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the body cannot be built, the hub refuses, or it cannot be
/// reached.
#[allow(clippy::too_many_arguments)]
pub async fn save_network(
    address: &str,
    action: &str,
    fields: &NetworkFields,
) -> Result<NetworkChange> {
    let body = serde_json::json!({
        "action": action,
        "client_id": fields.client_id,
        "secret": fields.secret,
        "dns_name": fields.dns_name,
        "tailnet": fields.tailnet,
        "code": fields.code,
        "team": fields.team,
        "email": fields.email,
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| aerie_core::AerieError::Invalid(format!("the network: {e}")))?;
    let target = aerie_hub::http::Target::parse(address)?;
    let request = post_request(
        &target,
        aerie_hub::workspace::NETWORK,
        &[],
        "application/json",
        &bytes,
    )?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(refusal(
            answer.status,
            &answer.body,
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the network answer: {e}")))?;
    Ok(NetworkChange {
        code: join_code_in(&parsed),
        share: parsed["share"]["link"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        teams: network_teams_in(&parsed),
        machines: machines_in(&parsed),
        suffix: parsed["suffix"].as_str().unwrap_or_default().to_owned(),
        dns_name: parsed["dns_name"].as_str().unwrap_or_default().to_owned(),
    })
}

/// The values a network change names. Each action reads the ones it needs, so a field left empty is
/// simply not part of that change.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkFields {
    /// The OAuth client id, for `configure`.
    pub client_id: String,
    /// The OAuth client secret, for `configure`.
    pub secret: String,
    /// A DNS suffix, for `configure`, a join, or a team node.
    pub dns_name: String,
    /// The network a credential names, for `configure`.
    pub tailnet: String,
    /// A join code or a node identifier, for `join` and `team-node`.
    pub code: String,
    /// The team by name or slug, for `team-node` and `share`.
    pub team: String,
    /// The Tailscale account a node is shared with, for `share`.
    pub email: String,
}

/// One machine on the person's own tailnet, as the discovery lists it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Machine {
    /// Tailscale's device identifier, which a share names.
    pub id: String,
    /// The `n…` node identifier.
    pub node_id: String,
    /// The hostname the machine gave itself.
    pub hostname: String,
    /// Its fully-qualified MagicDNS name, which is what a peer is paired by.
    pub fqdn: String,
    /// The platform it runs.
    pub os: String,
}

/// What a network change gave back: the fresh state, and any one-time value it issued.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkChange {
    /// A join code, when the change minted one.
    pub code: Option<JoinCode>,
    /// The link that shares a team's node with one person, when the change made one.
    pub share: String,
    /// Every team and its place on the network, so the window does not have to read again.
    pub teams: Vec<TeamNetwork>,
    /// The machines on the person's own tailnet, when the change was a discovery.
    pub machines: Vec<Machine>,
    /// The DNS suffix their names end with, derived from the machines.
    pub suffix: String,
    /// The suffix the hub has recorded, which is derived when it was not given.
    pub dns_name: String,
}

/// Reads the join code out of a network answer, if it has one.
fn join_code_in(parsed: &serde_json::Value) -> Option<JoinCode> {
    let key = parsed["code"]["key"].as_str().unwrap_or_default();
    if key.is_empty() {
        return None;
    }
    Some(JoinCode {
        key: key.to_owned(),
        expires_at: parsed["code"]["expires_at"].as_i64().unwrap_or(0),
        dns_name: parsed["code"]["dns_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    })
}

/// What the separate broadcast process says about itself.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct BroadcastHealth {
    /// True while the hub still accepts the process's token.
    pub enabled: bool,
    /// The stored broadcast scope the hub reported: `lan` or `public`.
    pub scope: String,
    /// The ffmpeg version the process found, when it found one.
    pub ffmpeg: Option<String>,
    /// Bots in the last scene it polled.
    pub bots: i64,
    /// MPEG-TS viewers connected now.
    pub ts_viewers: i64,
    /// True while the HLS encoder is running.
    pub hls_running: bool,
}

/// Reads `/health` from the separate broadcast process.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the address has no port, the process cannot be reached,
/// or the answer is not a health document.
pub async fn broadcast_health(url: &str) -> Result<BroadcastHealth> {
    let address = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim())
        .trim_end_matches('/');
    let mut target = aerie_hub::http::Target::parse(address)?;
    // A broadcast on the LAN is plaintext HTTP by design; the transport parser otherwise chooses TLS
    // for any non-loopback host.
    if url.trim().starts_with("http://") {
        target.tls = false;
    }
    let request = get_request(&target, "/health", &[])?;
    let answer =
        aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(format!(
            "the broadcast answered {}",
            answer.status
        )));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|error| aerie_core::AerieError::Storage(format!("the broadcast health: {error}")))
}

#[cfg(test)]
mod provider_grant_tests {
    use super::*;

    #[test]
    fn the_board_reads_a_grant_and_its_usage() {
        let body = serde_json::json!({
            "grants": [{
                "id": "g1",
                "provider": "local",
                "grantee_kind": "team",
                "grantee": "Lab",
                "models": ["qwen3-coder"],
                "purposes": ["verification"],
                "tokens_per_day": 1000,
                "tokens_per_month": null,
                "micros_per_month": 2000000,
                "expires_at": 100,
                "revoked": false,
                "expired": false,
                "usage": {
                    "tokens_today": 42,
                    "tokens_this_month": 84,
                    "micros_this_month": 500
                }
            }],
            "providers": ["local"],
            "teams": ["Lab"],
            "members": ["ada"]
        });
        let board = grant_board_in(&body);
        assert_eq!(board.grants.len(), 1);
        let grant = &board.grants[0];
        assert_eq!(grant.provider, "local");
        assert_eq!(grant.grantee, "Lab");
        assert_eq!(grant.grantee_kind, "team");
        assert_eq!(grant.models, vec!["qwen3-coder".to_owned()]);
        assert_eq!(grant.tokens_per_day, Some(1000));
        // A null cap is absent, not zero: zero would read as a cap of nothing.
        assert_eq!(grant.tokens_per_month, None);
        assert_eq!(grant.micros_per_month, Some(2_000_000));
        assert_eq!(grant.tokens_today, 42);
        assert_eq!(grant.micros_this_month, 500);
        assert_eq!(board.providers, vec!["local".to_owned()]);
        assert_eq!(board.members, vec!["ada".to_owned()]);
    }

    #[test]
    fn access_requests_read_the_question_and_whether_it_is_ours_to_answer() {
        let body = serde_json::json!({
            "requests": [
                {
                    "id": "r1",
                    "requester": "ada",
                    "target": "owner",
                    "kind": "provider",
                    "scope_type": "team",
                    "scope_id": "lab",
                    "summary": "small for review",
                    "reason": "a second family",
                    "task": "task-1",
                    "provider": "local",
                    "models": ["small"],
                    "purposes": ["verification"],
                    "state": "open",
                    "decision": "",
                    "decision_scope": "",
                    "tokens_per_day": null,
                    "micros_per_month": null,
                    "decision_expires_at": null,
                    "grant_id": "",
                    "expires_at": 100,
                    "created_at": 10,
                    "asked_of_me": true,
                    "expired": false
                },
                {
                    "id": "r2",
                    "requester": "owner",
                    "target": "ada",
                    "kind": "machine",
                    "summary": "a container",
                    "reason": "the build",
                    "state": "allowed",
                    "decision": "allow-task",
                    "decision_scope": "task",
                    "tokens_per_day": 5,
                    "micros_per_month": 1000,
                    "asked_of_me": false,
                    "expired": false
                }
            ]
        });
        let rows = access_requests_in(&body);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].asked_of_me);
        assert_eq!(rows[0].models, vec!["small".to_owned()]);
        assert_eq!(rows[0].provider, "local");
        assert!(!rows[1].asked_of_me);
        assert_eq!(rows[1].decision, "allow-task");
        assert_eq!(rows[1].tokens_per_day, Some(5));
        assert_eq!(rows[1].micros_per_month, Some(1000));
    }

    #[test]
    fn a_paused_reply_names_the_request_it_waits_on() {
        let body = serde_json::json!({
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "asked" },
                "finish_reason": "stop"
            }],
            "aerie": {
                "collaboration": {
                    "request": "r1",
                    "target": "owner",
                    "provider": "local",
                    "model": "small"
                }
            }
        });
        let wait = collaboration_in(&body).expect("a request");
        assert_eq!(wait.request, "r1");
        assert_eq!(wait.target, "owner");
        assert_eq!(wait.provider, "local");
        // An ordinary reply has no block, and an empty request is not a pause.
        assert!(collaboration_in(&serde_json::json!({})).is_none());
        assert!(
            collaboration_in(&serde_json::json!({
                "aerie": {"collaboration": {"request": ""}}
            }))
            .is_none()
        );
    }

    #[test]
    fn connectors_read_their_scope_credentials_and_the_deny_list() {
        let body = serde_json::json!({
            "connectors": [{
                "name": "github",
                "kind": "rest",
                "scope_kind": "project",
                "scope_id": "aerie",
                "host": "api.github.com",
                "port": 443,
                "path_prefixes": ["/repos"],
                "template": "/repos/{owner}/{repo}/issues",
                "operations": [
                    {"name": "read", "op": "read", "method": "GET", "template": "/repos/{owner}/{repo}/issues/{number}"},
                    {"name": "create", "op": "create", "method": "POST", "template": "/repos/{owner}/{repo}/issues"}
                ],
                "read_credential": true,
                "write_credential": false,
                "allow_private": false,
                "allow_delete": false,
                "rate_limit": 30,
                "rate_window": 60,
                "enabled": true
            }],
            "denies": [{"kind": "host", "value": "evil.example", "note": "out of scope"}],
            "presets": [{"id": "github"}, {"id": "jira"}],
            "scopes": ["environment", "project"]
        });
        let board = connector_board_in(&body);
        assert_eq!(board.connectors.len(), 1);
        assert_eq!(board.connectors[0].port, 443);
        assert!(board.connectors[0].read_credential);
        assert_eq!(
            board.connectors[0].operations,
            vec!["read".to_owned(), "create".to_owned()]
        );
        assert_eq!(board.presets, vec!["github".to_owned(), "jira".to_owned()]);
        assert_eq!(board.denies[0].value, "evil.example");
        assert_eq!(
            board.scopes,
            vec!["environment".to_owned(), "project".to_owned()]
        );
        assert!(
            connector_board_in(&serde_json::json!({}))
                .connectors
                .is_empty()
        );
    }

    #[test]
    fn handoffs_read_the_record_and_the_timeline_in_order() {
        let body = serde_json::json!({
            "handoffs": [{
                "from": "planner",
                "to": "builder",
                "scope": "the 1.0 branch",
                "next_action": "sign the tag",
                "transcript_ref": "conversation-1",
                "created_at": 20
            }],
            "timeline": [
                {"at": 10, "kind": "created", "detail": "ship the release [normal]"},
                {"at": 20, "kind": "handoff", "detail": "planner → builder"},
                {"at": 30, "kind": "state", "detail": "now assigned · owner builder"}
            ]
        });
        let board = handoff_board_in(&body);
        assert_eq!(board.handoffs.len(), 1);
        assert_eq!(board.handoffs[0].next_action, "sign the tag");
        assert_eq!(board.timeline.len(), 3);
        assert_eq!(board.timeline[0].kind, "created");
        assert!(handoff_board_in(&serde_json::json!({})).timeline.is_empty());
    }

    #[test]
    fn deferred_reads_the_queue_and_a_task_s_own_outcome() {
        let body = serde_json::json!({
            "tasks": [{
                "id": "d1",
                "kind": "summary",
                "prompt": "summarise the changelog",
                "by_time": null,
                "cost_ceiling_micros": 1000,
                "state": "done",
                "output": "three fixes",
                "error": "",
                "provider": "local",
                "model": "small",
                "tokens": 12,
                "cost_micros": 0
            }],
            "window": {"start": 1320, "end": 420, "timezone": "Europe/London"}
        });
        let board = deferred_board_in(&body);
        assert_eq!(board.tasks.len(), 1);
        assert_eq!(board.tasks[0].state, "done");
        assert_eq!(board.tasks[0].output, "three fixes");
        assert_eq!(board.tasks[0].cost_ceiling_micros, 1000);
        let window = board.window.expect("the paid-work window");
        assert_eq!(window.start, 1320);
        assert_eq!(window.end, 420);
        assert_eq!(window.timezone, "Europe/London");
        let empty = deferred_board_in(&serde_json::json!({}));
        assert!(empty.tasks.is_empty());
        assert!(empty.window.is_none());
    }

    #[test]
    fn memory_reads_its_entries_and_the_choices_a_form_offers() {
        let body = serde_json::json!({
            "entries": [{
                "id": "m1",
                "text": "the deploy key lives in 1Password",
                "kind": "fact",
                "scope": "workspace",
                "scope_key": "aerie",
                "source": "docs/deploy.md",
                "author": "owner",
                "confidence": 0.8,
                "created_at": 10,
                "expires_at": null,
                "pinned": true,
                "embedding_model": ""
            }],
            "kinds": ["fact", "preference"],
            "scopes": ["user", "workspace"]
        });
        let board = memory_board_in(&body);
        assert_eq!(board.entries.len(), 1);
        assert_eq!(board.entries[0].scope_key, "aerie");
        assert_eq!(board.entries[0].confidence, 0.8);
        assert!(board.entries[0].pinned);
        assert_eq!(
            board.kinds,
            vec!["fact".to_owned(), "preference".to_owned()]
        );
        assert_eq!(
            board.scopes,
            vec!["user".to_owned(), "workspace".to_owned()]
        );
        assert_eq!(encode_query("deploy key"), "deploy%20key");
        assert_eq!(encode_query("a&b"), "a%26b");
    }

    #[test]
    fn reviews_read_the_project_the_job_and_whether_the_due_time_passed() {
        let body = serde_json::json!({
            "assignments": [{
                "id": "a1",
                "project": "shared",
                "job": "job-1",
                "role": "reviewer",
                "due_at": 100,
                "overdue": true,
                "state": "assigned"
            }]
        });
        let rows = review_assignments_in(&body);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].project, "shared");
        assert_eq!(rows[0].job, "job-1");
        assert_eq!(rows[0].role, "reviewer");
        assert_eq!(rows[0].due_at, Some(100));
        assert!(rows[0].overdue);
        assert!(review_assignments_in(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn peer_tokens_read_what_a_token_opens_and_the_peers_a_form_may_ask() {
        let body = serde_json::json!({
            "tokens": [{
                "provider": "local",
                "models": ["small", "large"],
                "purposes": ["general"],
                "expires_at": 1_000,
                "peer": "fp-a",
                "grant": "grant-1"
            }],
            "peers": [{
                "id": "peer-a",
                "fingerprint": "fp-a",
                "endpoint": "https://peer.example:7443"
            }]
        });
        let board = peer_tokens_in(&body);
        assert_eq!(board.tokens.len(), 1);
        assert_eq!(board.tokens[0].provider, "local");
        assert_eq!(
            board.tokens[0].models,
            vec!["small".to_owned(), "large".to_owned()]
        );
        assert_eq!(board.tokens[0].purposes, vec!["general".to_owned()]);
        assert_eq!(board.tokens[0].peer, "fp-a");
        assert_eq!(board.tokens[0].expires_at, 1_000);
        assert_eq!(board.peers.len(), 1);
        assert_eq!(board.peers[0].fingerprint, "fp-a");
        // An older hub that does not list peers still answers with its tokens.
        let tokens_only = peer_tokens_in(&serde_json::json!({"tokens": []}));
        assert!(tokens_only.tokens.is_empty());
        assert!(tokens_only.peers.is_empty());
    }

    #[test]
    fn a_cap_field_is_empty_or_a_positive_number_and_a_cost_is_dollars() {
        assert_eq!(cap("", "tokens per day").unwrap(), None);
        assert_eq!(cap(" 1_000 ", "tokens per day").unwrap(), Some(1000));
        assert_eq!(cap("0", "tokens per day").unwrap(), None);
        assert!(cap("-5", "tokens per day").is_err());
        assert!(cap("many", "tokens per day").is_err());
        assert_eq!(cost_cap("").unwrap(), None);
        assert_eq!(cost_cap("2").unwrap(), Some(2_000_000));
        assert_eq!(cost_cap("0.25").unwrap(), Some(250_000));
        assert!(cost_cap("-1").is_err());
    }

    #[test]
    fn team_read_keeps_spend_only_when_the_hub_supplied_it() {
        let body = serde_json::json!({
            "range": "24h",
            "from": 1,
            "to": 2,
            "totals": {"calls": 3, "input_tokens": 10, "output_tokens": 5, "cost_micros": 100, "unpriced_calls": 0},
            "teams": [{
                "id": "t1",
                "name": "Lab",
                "slug": "lab",
                "per_person": false,
                "members": [{"name": "bob", "status": "active"}],
                "roles": ["reviewer"],
                "bindings": [{
                    "member": "bob",
                    "role": "reviewer",
                    "scope_type": "team",
                    "scope_id": "t1",
                    "scope_name": "Lab"
                }],
                "invitations": [{
                    "role": "reviewer",
                    "scope_type": "team",
                    "scope_id": "t1",
                    "scope_name": "Lab",
                    "email": "",
                    "expires_at": 10,
                    "accepted": false,
                    "revoked": false
                }]
            }]
        });
        let read = usage_team_of(&body, "24h");
        assert_eq!(read.totals.calls, 3);
        assert!(!read.teams[0].per_person);
        assert!(read.teams[0].members[0].spend.is_none());
        assert_eq!(read.teams[0].bindings[0].scope_name, "Lab");
        assert_eq!(read.teams[0].invitations[0].role, "reviewer");

        let mut visible = body.clone();
        visible["teams"][0]["per_person"] = serde_json::json!(true);
        visible["teams"][0]["members"][0]["spend"] = serde_json::json!({
            "calls": 1,
            "input_tokens": 10,
            "output_tokens": 5,
            "cost_micros": 60,
            "unpriced_calls": 0
        });
        let read = usage_team_of(&visible, "24h");
        assert!(read.teams[0].per_person);
        assert_eq!(read.teams[0].members[0].spend.unwrap().cost_micros, 60);
    }

    #[test]
    fn management_reads_the_stored_broadcast_scope() {
        let state = management_of(&serde_json::json!({
            "dashboard_enabled": true,
            "broadcast_enabled": true,
            "broadcast_scope": "public",
            "broadcast_token_present": true,
            "change_rule": "rule",
            "updated_at": 5,
            "updated_by": "owner",
            "broadcast_url": "http://192.168.1.5:7090"
        }));
        assert_eq!(state.broadcast_scope, "public");
        assert_eq!(state.broadcast_url, "http://192.168.1.5:7090");
    }

    #[test]
    fn the_lab_reads_snapshot_records_and_says_when_they_are_absent() {
        let body = serde_json::json!({
            "on": true,
            "resources": [],
            "snapshots": [
                {
                    "id": "s1",
                    "label": "before-upgrade",
                    "hash": "git:4f4e4f6",
                    "operator": "alice",
                    "recorded_at": 1_700_000_000,
                    "baseline": true,
                    "baseline_at": 1_700_000_100
                },
                {
                    "id": "s2",
                    "label": "after-upgrade",
                    "hash": "git:9a9a9a9",
                    "operator": "bob",
                    "recorded_at": 1_700_000_200,
                    "baseline": false,
                    "baseline_at": 0
                }
            ],
            "message": ""
        });
        let lab = lab_in(&body);
        let snapshots = lab.snapshots.expect("the answer listed snapshots");
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].label, "before-upgrade");
        assert_eq!(snapshots[0].hash, "git:4f4e4f6");
        assert_eq!(snapshots[0].operator, "alice");
        assert_eq!(snapshots[0].recorded_at, 1_700_000_000);
        assert!(snapshots[0].baseline);
        assert_eq!(snapshots[0].baseline_at, 1_700_000_100);
        assert!(!snapshots[1].baseline);
        assert_eq!(snapshots[1].baseline_at, 0);

        // An answer with no snapshots key is not an empty list: the panel says it was not listed.
        let old = lab_in(&serde_json::json!({"on": true, "resources": []}));
        assert_eq!(old.snapshots, None);
        // An explicit empty array means the resource recorded none.
        let none = lab_in(&serde_json::json!({"snapshots": []}));
        assert_eq!(none.snapshots, Some(Vec::new()));
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub more: bool,
}

#[derive(serde::Deserialize)]
pub(crate) struct SearchHit {
    pub bot: String,
    pub title: String,
    pub id: String,
    pub role: String,
    pub excerpt: String,
    pub ordinal: i32,
}

pub(crate) async fn search_history(address: &str, query: &str, offset: i32) -> Result<SearchPage> {
    setup_state(address).await?;
    let response = post_json(
        address,
        &format!("{}/search", aerie_hub::conversations::PATH),
        &serde_json::json!({"query":query,"offset":offset}),
    )
    .await?;
    serde_json::from_value(response)
        .map_err(|error| aerie_core::AerieError::Storage(error.to_string()))
}

pub(crate) async fn branch(
    address: &str,
    id: &str,
    omit: usize,
    expected: usize,
) -> Result<ConversationSummary> {
    setup_state(address).await?;
    let response = post_json(
        address,
        &format!("{}/branch", aerie_hub::conversations::PATH),
        &serde_json::json!({"id":id,"omit":omit,"expected":expected}),
    )
    .await?;
    serde_json::from_value(response)
        .map_err(|error| aerie_core::AerieError::Storage(error.to_string()))
}
