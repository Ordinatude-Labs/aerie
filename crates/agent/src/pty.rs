//! The terminal transport.
//!
//! A terminal is one pseudo-terminal that runs one program with its arguments.
//! The argument vector is the command of the request, and the hub sends the
//! keystrokes on the same authenticated session as the jobs.
//!
//! The gate is the same gate as a job:
//!
//! 1. `clients.pty` must be true, and [`crate::clients::decide`] must allow the
//!    terminal. Both are off by default.
//! 2. The working directory must resolve inside an allowed root.
//! 3. The policy classifies the command exactly as a job. An R2 action opens a
//!    terminal only when the open request carries a grant that this agent
//!    verifies for this machine, this command, and this time. The hub holds the
//!    approval row and spends it, so the agent does not need the hub store. An
//!    R3 action is always refused, and no approval changes that.
//!
//! A terminal runs in the job namespace, with `no_new_privs`. It writes the
//! audit rows `pty.open`, with the length of the vector, the working directory,
//! and the grant identifier, and `pty.close`, with the duration. It never
//! writes the keystrokes and never writes the output.
//!
//! # The grant
//!
//! The grant signature covers the body, which names the machine, the action
//! hash, the nonce, and the expiry. The agent builds the action hash from the
//! vector that it receives, so a grant for one command never allows another.
//! The verifying key is the public key in `<data-dir>/approval-key.json`, pinned
//! on the first welcome; this machine holds no private key. A grant identifier
//! is written once to `<data-dir>/used-grants`, mode `0600`, so this machine
//! refuses a replay even when the hub cannot see the second attempt.
//!
//! The build does not use `unsafe` code. A session with a controlling terminal
//! needs `setsid(2)` after the fork, and `std` has no safe hook for that. The
//! transport therefore starts `setsid --ctty` from util-linux, which calls
//! `setsid` and `TIOCSCTTY` before it replaces itself with the command. The
//! spawned process is not a group leader, so `setsid` does not fork and its
//! identifier stays the identifier of the terminal process. A machine without
//! `setsid` refuses a terminal rather than run one with no controlling
//! terminal.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use aerie_core::{AerieError, Result};
use aerie_policy::{CapabilitySet, PolicyBundle, RiskClass};
use rustix::fs::{Mode, OFlags, open as open_file};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::mpsc;

use crate::clients::{Client, ClientDecision};
use crate::config::AgentConfig;

/// The most bytes that one output chunk carries.
///
/// The limit script is not used here, so the chunk size is the only bound on
/// one frame. A pty returns what is available, which is smaller in practice.
const CHUNK_BYTES: usize = 16 * 1024;

/// The longest terminal identifier, in bytes.
const MAX_ID_BYTES: usize = 128;

/// The append-only file that holds the grant identifiers this machine used.
const USED_GRANTS_FILE: &str = "used-grants";

/// The lock that makes a check of the used grant file one step with an append.
static USED_GRANTS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long the reader gets to deliver output after a close, in milliseconds.
const CLOSE_GRACE_MS: u64 = 500;

/// The sender of the frames of a terminal.
pub type PtySink = tokio::sync::mpsc::UnboundedSender<String>;

/// One request to open a terminal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PtySpec {
    /// The terminal identifier.
    pub terminal_id: String,
    /// The program and its arguments. The first element is the program, as an
    /// absolute path.
    pub argv: Vec<String>,
    /// The working directory.
    pub cwd: String,
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// True when the caller may not send input.
    pub read_only: bool,
    /// The signed grant for a command that needs an approval.
    pub grant: Option<aerie_policy::grant::ApprovalGrant>,
}

/// One step of the terminal loop.
enum Step {
    /// One chunk from the reader thread, an error, or the end of the channel.
    Chunk(Option<std::result::Result<Vec<u8>, String>>),
    /// A command from the session, or the end of the command channel.
    Command(Option<PtyCommand>),
}

/// One command for a running terminal.
#[derive(Debug)]
enum PtyCommand {
    /// Bytes for the terminal.
    Input(Vec<u8>),
    /// A new window size.
    Resize { cols: u16, rows: u16 },
    /// Stop the terminal.
    Close,
}

/// The handle that the session holds for one terminal.
#[derive(Clone, Debug)]
pub struct PtyHandle {
    terminal_id: String,
    read_only: bool,
    commands: mpsc::UnboundedSender<PtyCommand>,
}

impl PtyHandle {
    /// Returns the terminal identifier.
    #[must_use]
    pub fn terminal_id(&self) -> &str {
        &self.terminal_id
    }

    /// Returns true when the terminal refuses input.
    #[must_use]
    pub const fn read_only(&self) -> bool {
        self.read_only
    }

    /// Sends user input to the terminal.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::PolicyDenied`] when the terminal is read only, and
    /// [`AerieError::NotFound`] when the terminal has already closed.
    pub fn input(&self, data: Vec<u8>) -> Result<()> {
        if self.read_only {
            return Err(AerieError::PolicyDenied(
                "this terminal is read only, so input is refused".to_owned(),
            ));
        }
        if data.is_empty() {
            return Ok(());
        }
        self.send(PtyCommand::Input(data))
    }

    /// Sends a new window size.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::NotFound`] when the terminal has already closed.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.send(PtyCommand::Resize { cols, rows })
    }

    /// Asks the terminal to stop.
    ///
    /// The task records `pty.close` and sends `pty.closed` after the process
    /// ends.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::NotFound`] when the terminal has already closed.
    pub fn close(&self) -> Result<()> {
        self.send(PtyCommand::Close)
    }

    fn send(&self, command: PtyCommand) -> Result<()> {
        self.commands.send(command).map_err(|_| {
            AerieError::NotFound(format!("the terminal {} is closed", self.terminal_id))
        })
    }
}

/// What the gate allows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateAllowance {
    risk: RiskClass,
    grant_id: Option<String>,
}

impl GateAllowance {
    /// Returns the risk class of the command.
    #[must_use]
    pub const fn risk(&self) -> RiskClass {
        self.risk
    }

    /// Returns the grant identifier of the open.
    ///
    /// The value is present only for an R2 command.
    #[must_use]
    pub fn grant_id(&self) -> Option<&str> {
        self.grant_id.as_deref()
    }
}

/// Returns the data directory that holds the approval key and the used grants.
fn data_dir(config: &AgentConfig) -> Result<&Path> {
    config.data_dir.as_deref().ok_or_else(|| {
        AerieError::Config(
            "the config needs a data directory, so a grant can be verified".to_owned(),
        )
    })
}

/// Returns the approval key that this agent pinned at enrolment.
///
/// There is no private key on this machine. Without a pinned public key no
/// grant verifies, so the check fails closed.
fn pinned_key(config: &AgentConfig) -> Result<crate::pinned::PinnedKey> {
    crate::pinned::load(data_dir(config)?)?.ok_or_else(|| {
        AerieError::PolicyDenied(
            "this machine has pinned no approval key, so it cannot verify a grant; \
             connect it to its hub once"
                .to_owned(),
        )
    })
}

/// Checks one grant against this machine, this command, and this time.
///
/// The signature covers the grant body, which names the machine, the action
/// hash, the nonce, and the expiry. A grant for another machine or another
/// command therefore fails, and a grant signed by a key this machine has not
/// pinned fails before its facts are read.
pub(crate) fn verify_grant(
    config: &AgentConfig,
    machine_id: &str,
    argv: &[String],
    grant: &aerie_policy::grant::ApprovalGrant,
) -> Result<()> {
    if grant.body.approval_id.is_empty() || grant.body.approval_id.chars().any(char::is_control) {
        return Err(AerieError::PolicyDenied(
            "the grant identifier is not valid".to_owned(),
        ));
    }
    // A grant names the machine it was issued for. An empty identifier matches no
    // grant, and reporting that as a signature failure sends an operator looking
    // for a key problem that does not exist.
    if machine_id.trim().is_empty() {
        return Err(AerieError::PolicyDenied(
            "this job carries no machine identifier, so no approval can name it".to_owned(),
        ));
    }
    if grant.body.machine_id != machine_id {
        return Err(AerieError::PolicyDenied(
            "the approval was issued for another machine".to_owned(),
        ));
    }
    let pinned = pinned_key(config)?;
    if pinned.key_id != grant.key_id {
        return Err(AerieError::PolicyDenied(format!(
            "the approval was signed by key {}, and this machine pinned {}",
            grant.key_id, pinned.key_id
        )));
    }
    let verifying = pinned.verifying_key()?;
    let action_hash = aerie_policy::grant::action_hash(argv);
    grant
        .verify(&verifying, &action_hash, aerie_core::now_unix())
        .map_err(|error| {
            let text = match error {
                aerie_policy::grant::GrantError::Expired => {
                    "the approval expired; run `aerie-hub approve` to issue a new one".to_owned()
                }
                aerie_policy::grant::GrantError::ActionMismatch => {
                    "the approval is for another command".to_owned()
                }
                other => format!("the approval is not signed by this hub: {other}"),
            };
            AerieError::PolicyDenied(text)
        })?;
    Ok(())
}

/// Returns the path of the append-only file that holds the used grant ids.
fn used_grants_path(config: &AgentConfig) -> Result<PathBuf> {
    Ok(data_dir(config)?.join(USED_GRANTS_FILE))
}

/// Returns the text of the used grant file, or an empty string when it is new.
fn read_used_grants(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(AerieError::Storage(format!(
            "read the used grants: {error}"
        ))),
    }
}

/// Returns true when this machine has already accepted the grant.
pub(crate) fn grant_used(config: &AgentConfig, id: &str) -> Result<bool> {
    let path = used_grants_path(config)?;
    let _guard = USED_GRANTS_LOCK
        .lock()
        .map_err(|_| AerieError::Internal("the used grant lock".to_owned()))?;
    let text = read_used_grants(&path)?;
    Ok(text.lines().any(|line| line == id))
}

/// Checks the grant for a replay and records it in one step.
///
/// The file is append-only and mode `0600`, so a later open of the same grant
/// fails on this machine even when the hub cannot see the attempt.
pub(crate) fn record_grant(config: &AgentConfig, id: &str) -> Result<()> {
    let path = used_grants_path(config)?;
    let _guard = USED_GRANTS_LOCK
        .lock()
        .map_err(|_| AerieError::Internal("the used grant lock".to_owned()))?;
    if read_used_grants(&path)?.lines().any(|line| line == id) {
        return Err(AerieError::PolicyDenied(
            "the approval was already used on this machine".to_owned(),
        ));
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| AerieError::Storage(format!("open the used grants: {error}")))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|error| AerieError::Storage(format!("set the used grants mode: {error}")))?;
    writeln!(file, "{id}")
        .and_then(|()| file.sync_all())
        .map_err(|error| AerieError::Storage(format!("write the used grants: {error}")))?;
    Ok(())
}

/// Checks the gate for one terminal without opening it.
///
/// An R2 command passes only when the request carries a grant that this agent
/// verifies for this machine, this exact command, and this time, and that no
/// earlier open on this machine used. This call does not record the grant, so a
/// caller that only asks for a decision spends nothing.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the client is off, when the
/// directory is outside the roots, when the policy refuses the command, or when
/// an R2 command has no usable grant, and [`AerieError::Invalid`] when the
/// request names no usable terminal or command.
pub async fn gate(
    config: &AgentConfig,
    bundle: &PolicyBundle,
    capabilities: &CapabilitySet,
    _store: &aerie_store::Store,
    machine_id: &str,
    spec: &PtySpec,
) -> Result<GateAllowance> {
    if spec.terminal_id.trim().is_empty() || spec.terminal_id.len() > MAX_ID_BYTES {
        return Err(AerieError::Invalid(
            "a terminal needs an identifier of at most 128 bytes".to_owned(),
        ));
    }
    if !config.clients.pty
        || crate::clients::decide(Client::Pty, config.clients.pty, config.clients.files)
            != ClientDecision::Allowed
    {
        return Err(AerieError::PolicyDenied(
            "the terminal client is off on this machine; set `clients.pty` to true to allow it"
                .to_owned(),
        ));
    }
    let Some(program) = spec.argv.first() else {
        return Err(AerieError::Invalid(
            "the terminal command is empty".to_owned(),
        ));
    };
    let command = Path::new(program);
    if !command.is_absolute() {
        return Err(AerieError::Invalid(
            "the terminal command must be an absolute path".to_owned(),
        ));
    }
    if !command.exists() {
        return Err(AerieError::Invalid(format!(
            "the terminal command {program} does not exist"
        )));
    }
    crate::guard::check_cwd(&spec.cwd, &config.allowed_roots)?;
    let argv = &spec.argv;
    // The job runner refuses an action that needs an approval before the
    // caller can supply one. A terminal supplies one here, so the terminal
    // reads the class and the policy decision directly.
    let engine = aerie_policy::PolicyEngine::new(bundle, capabilities);
    let risk = match engine.classify(argv)? {
        aerie_policy::Classified::HardDeny(reason) => {
            return Err(AerieError::PolicyDenied(format!(
                "the terminal command is refused: {reason}"
            )));
        }
        aerie_policy::Classified::Class(risk) => risk,
    };
    let decision = engine.decide(&aerie_policy::Request {
        argv,
        capability: aerie_policy::exec_capability(risk),
    })?;
    if decision.is_denied() {
        return Err(AerieError::PolicyDenied(format!(
            "the terminal command is refused: {}",
            decision.reason()
        )));
    }
    if risk == RiskClass::R3 {
        return Err(AerieError::PolicyDenied(format!(
            "the terminal command is {}, and a terminal never runs a critical action; an \
             approval does not change that",
            risk.label()
        )));
    }
    if risk != RiskClass::R2 {
        if !decision.is_allowed() {
            return Err(AerieError::PolicyDenied(format!(
                "the terminal command is refused: {}",
                decision.reason()
            )));
        }
        return Ok(GateAllowance {
            risk,
            grant_id: None,
        });
    }
    let Some(grant) = spec.grant.as_ref() else {
        return Err(AerieError::PolicyDenied(format!(
            "the terminal command is {}, and it needs a per-action approval for this exact \
             command; run `aerie-hub approve --machine {machine_id} -- {}` first",
            risk.label(),
            spec.argv.join(" ")
        )));
    };
    verify_grant(config, machine_id, argv, grant)?;
    if grant_used(config, &grant.body.approval_id)? {
        return Err(AerieError::PolicyDenied(
            "the approval was already used on this machine".to_owned(),
        ));
    }
    Ok(GateAllowance {
        risk,
        grant_id: Some(grant.body.approval_id.clone()),
    })
}

/// Opens one terminal and starts its task.
///
/// The audit row `pty.open` is written before the process starts. A terminal
/// does not start when the row cannot be written, because the row is part of
/// the guarantee.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the gate refuses the terminal,
/// [`AerieError::Config`] when `setsid` is absent or the pty cannot be opened,
/// and [`AerieError::Storage`] when the audit row cannot be written.
pub async fn open(
    config: &AgentConfig,
    bundle: &PolicyBundle,
    capabilities: &CapabilitySet,
    store: &aerie_store::Store,
    machine_id: &str,
    spec: PtySpec,
    sink: PtySink,
) -> Result<(PtyHandle, tokio::task::JoinHandle<()>)> {
    let allowance = match gate(config, bundle, capabilities, store, machine_id, &spec).await {
        Ok(allowance) => allowance,
        Err(error) => {
            audit_refused(store, machine_id, &spec.terminal_id, &error).await;
            return Err(error);
        }
    };
    let risk = allowance.risk();
    let grant_id = allowance.grant_id().map(str::to_owned);
    if !setsid_available() {
        let error = AerieError::Config(
            "a terminal needs `setsid` from util-linux, and it is not on this host".to_owned(),
        );
        audit_refused(store, machine_id, &spec.terminal_id, &error).await;
        return Err(error);
    }
    // The grant opens one terminal on this machine. The identifier is written
    // before the process starts, so a failure to start does not leave a grant
    // that this machine accepts again.
    if let Some(grant_id) = &grant_id
        && let Err(error) = record_grant(config, grant_id)
    {
        audit_refused(store, machine_id, &spec.terminal_id, &error).await;
        return Err(error);
    }
    // Fail closed: the row is part of the guarantee. The detail holds the
    // length of the vector and the working directory, never the vector itself.
    audit(
        store,
        machine_id,
        "pty.open",
        &json!({
            "terminal_id": spec.terminal_id,
            "argv_len": spec.argv.len(),
            "cwd": spec.cwd,
            "risk_class": risk.as_str(),
            "grant_id": grant_id,
        }),
    )
    .await?;

    let (master, slave) = pair(&spec)?;
    let launch = launch_vector(config, &spec)?;
    let mut command = tokio::process::Command::new(&launch[0]);
    command
        .args(&launch[1..])
        .current_dir(&spec.cwd)
        .stdin(std::process::Stdio::from(clone_fd(&slave)?))
        .stdout(std::process::Stdio::from(clone_fd(&slave)?))
        .stderr(std::process::Stdio::from(slave))
        .kill_on_drop(true);
    // The same clean environment as a job. `TERM` is added because a terminal
    // without it shows a program a plain pipe.
    command.env_clear();
    if let Ok(path) = std::env::var("PATH") {
        command.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        command.env("HOME", home);
    }
    command.env("TERM", "xterm-256color");
    // No process group is set here. `setsid` must not be a group leader, or it
    // forks and the identifier of the child is lost. It becomes a session
    // leader through `setsid(2)` instead, so its group identifier equals its
    // own identifier and one group kill reaches the whole terminal tree.
    let mut child = command
        .spawn()
        .map_err(|e| AerieError::Config(format!("start the terminal: {e}")))?;
    let pid = child
        .id()
        .ok_or_else(|| AerieError::Internal("the terminal process has no identifier".to_owned()))?;

    // A terminal is a deliberate child that leads its own session, which is exactly what a daemon
    // left by a job looks like. Registering it is what keeps a job finishing at the same moment from
    // taking somebody's terminal for a daemon and killing it (§7.49.250).
    crate::daemon::adopt(pid);

    let started = Instant::now();
    if !wait_for_session(pid).await {
        let _ = kill_group(pid);
        let _ = child.wait().await;
        crate::daemon::release(pid);
        audit_close(store, machine_id, &spec.terminal_id, started).await;
        return Err(AerieError::Config(
            "the terminal did not start in its own session, so it does not open".to_owned(),
        ));
    }

    // The master goes to the blocking pool, so a terminal costs no busy loop.
    // The size descriptor is a copy, because the files own their descriptors.
    let size_fd = clone_fd(&master)?;
    // The read runs on its own thread. A cancelled read on the blocking pool
    // can consume bytes and drop them, and a terminal must not lose output.
    // The write needs a separate descriptor, because the read owns this one.
    let (chunks, receiver_chunks) = mpsc::unbounded_channel();
    let reader = std::fs::File::from(clone_fd(&master)?);
    std::thread::spawn(move || read_loop(reader, chunks));
    let writer = tokio::fs::File::from_std(std::fs::File::from(master));
    let (commands, receiver) = mpsc::unbounded_channel();
    let terminal = PtyTerminal {
        terminal_id: spec.terminal_id.clone(),
        chunks: receiver_chunks,
        writer,
        size_fd,
        child,
        pid,
        commands: receiver,
        started,
        seq: 0,
    };
    let handle = PtyHandle {
        terminal_id: spec.terminal_id.clone(),
        read_only: spec.read_only,
        commands,
    };
    let _ = emit(
        &sink,
        aerie_protocol::messages::Payload::PtyOpened(aerie_protocol::messages::PtyOpened {
            terminal_id: spec.terminal_id,
        }),
    );
    let task = tokio::spawn(terminal.run(store.clone(), machine_id.to_owned(), sink));
    Ok((handle, task))
}

/// A terminal that has a process and a master descriptor.
struct PtyTerminal {
    terminal_id: String,
    chunks: mpsc::UnboundedReceiver<std::result::Result<Vec<u8>, String>>,
    writer: tokio::fs::File,
    size_fd: OwnedFd,
    child: tokio::process::Child,
    pid: u32,
    commands: mpsc::UnboundedReceiver<PtyCommand>,
    started: Instant,
    seq: u64,
}

impl PtyTerminal {
    /// Drives the terminal until the process ends or the session closes it.
    async fn run(mut self, store: aerie_store::Store, machine_id: String, sink: PtySink) {
        let mut failure: Option<String> = None;
        loop {
            let step = tokio::select! {
                chunk = self.chunks.recv() => Step::Chunk(chunk),
                command = self.commands.recv() => Step::Command(command),
            };
            match step {
                Step::Chunk(None) => break,
                Step::Chunk(Some(Ok(data))) if data.is_empty() => break,
                Step::Chunk(Some(Ok(data))) => self.emit_output(&sink, &data),
                Step::Chunk(Some(Err(message))) => {
                    failure = Some(format!("cannot read the terminal: {message}"));
                    break;
                }
                Step::Command(Some(PtyCommand::Input(data))) => {
                    if let Err(error) = self.writer.write_all(&data).await {
                        failure = Some(format!("cannot write to the terminal: {error}"));
                        break;
                    }
                }
                Step::Command(Some(PtyCommand::Resize { cols, rows })) => {
                    if let Err(error) = tcsetwinsize(&self.size_fd, size(cols, rows)) {
                        tracing::warn!(%error, "cannot resize the terminal");
                    }
                }
                Step::Command(Some(PtyCommand::Close) | None) => {
                    // The close is the end of input for a shell. The program
                    // gets an end-of-file byte, then the reader has a short
                    // moment to deliver what the program wrote. A hard kill
                    // here would drop the last output of the terminal.
                    let _ = self.writer.write_all(&[0x04]).await;
                    self.drain(
                        std::time::Duration::from_millis(CLOSE_GRACE_MS),
                        &sink,
                        &mut failure,
                    )
                    .await;
                    break;
                }
            }
        }

        // The leader may have left a child in its group, so the whole group
        // dies before the wait. The group identifier equals the leader
        // identifier, because `setsid` made the leader a session leader.
        let _ = kill_group(self.pid);
        let status = self.child.wait().await;
        crate::daemon::release(self.pid);
        audit_close(&store, &machine_id, &self.terminal_id, self.started).await;
        match failure {
            Some(message) => {
                let _ = emit(
                    &sink,
                    aerie_protocol::messages::Payload::PtyError(
                        aerie_protocol::messages::PtyError {
                            terminal_id: self.terminal_id,
                            message,
                        },
                    ),
                );
            }
            None => {
                let signal = status
                    .as_ref()
                    .ok()
                    .and_then(std::os::unix::process::ExitStatusExt::signal);
                let _ = emit(
                    &sink,
                    aerie_protocol::messages::Payload::PtyClosed(
                        aerie_protocol::messages::PtyClosed {
                            terminal_id: self.terminal_id,
                            exit_code: status.ok().and_then(|status| status.code()),
                            signal,
                            duration_ms: millis(self.started),
                        },
                    ),
                );
            }
        }
    }

    /// Reads the output that the program wrote before it ends.
    ///
    /// The grace period bounds the wait, so a program that ignores the end of
    /// input cannot hold the terminal open.
    async fn drain(
        &mut self,
        grace: std::time::Duration,
        sink: &PtySink,
        failure: &mut Option<String>,
    ) {
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            tokio::select! {
                chunk = self.chunks.recv() => match chunk {
                    Some(Ok(data)) if data.is_empty() => return,
                    Some(Ok(data)) => self.emit_output(sink, &data),
                    Some(Err(message)) => {
                        *failure = Some(format!("cannot read the terminal: {message}"));
                        return;
                    }
                    None => return,
                },
                () = tokio::time::sleep_until(deadline) => return,
            }
        }
    }

    fn emit_output(&mut self, sink: &PtySink, data: &[u8]) {
        let payload =
            aerie_protocol::messages::Payload::PtyOutput(aerie_protocol::messages::PtyOutput {
                terminal_id: self.terminal_id.clone(),
                seq: self.seq,
                data_hex: aerie_core::hash::hex_encode(data),
            });
        self.seq = self.seq.saturating_add(1);
        let _ = emit(sink, payload);
    }
}

/// Sends one payload as an envelope.
fn emit(sink: &PtySink, payload: aerie_protocol::messages::Payload) -> Result<()> {
    let envelope = aerie_protocol::Envelope::new(payload);
    let bytes = envelope.to_bytes()?;
    sink.send(String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|_| AerieError::NotFound("the session is closed".to_owned()))
}

/// Opens the master and the slave of one pty.
fn pair(spec: &PtySpec) -> Result<(OwnedFd, OwnedFd)> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)
        .map_err(|e| AerieError::Config(format!("open a pty: {e}")))?;
    // `posix_openpt` has no `O_CLOEXEC` on macOS, so the flag is set after the open; it keeps the
    // master out of a later child's descriptor table on every Unix.
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)
        .map_err(|e| AerieError::Config(format!("mark the pty close-on-exec: {e}")))?;
    grantpt(&master).map_err(|e| AerieError::Config(format!("grant the pty: {e}")))?;
    unlockpt(&master).map_err(|e| AerieError::Config(format!("unlock the pty: {e}")))?;
    let name = ptsname(&master, Vec::new())
        .map_err(|e| AerieError::Config(format!("name the pty: {e}")))?;
    // `NOCTTY` keeps the agent from taking the slave as its own controlling
    // terminal. The terminal process does that, after `setsid`.
    let slave = open_file(
        Path::new(OsStr::from_bytes(name.as_bytes())),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map_err(|e| AerieError::Config(format!("open the pty slave: {e}")))?;
    tcsetwinsize(&slave, size(spec.cols, spec.rows))
        .map_err(|e| AerieError::Config(format!("set the terminal size: {e}")))?;
    Ok((master, slave))
}

/// Returns the window size, with a default for an empty value.
const fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: if rows == 0 { 24 } else { rows },
        ws_col: if cols == 0 { 80 } else { cols },
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Returns the launch vector for a terminal.
///
/// The order matches a job: the namespace wrapper, then the program. `setsid`
/// sits inside the namespace, because it must run in the namespace that the
/// terminal gets. `setpriv` sits outside, so `no_new_privs` covers the tree.
fn launch_vector(config: &AgentConfig, spec: &PtySpec) -> Result<Vec<String>> {
    let mut argv = vec!["setsid".to_owned(), "--ctty".to_owned()];
    argv.extend(spec.argv.iter().cloned());
    argv = crate::egress::wrap_policy(
        config.egress,
        aerie_policy::NetworkPolicy::None,
        None,
        &argv,
    )?;
    with_no_new_privs(&config.sandbox, crate::sandbox::setpriv_available(), &argv)
}

/// Wraps a vector so that the terminal cannot gain privilege.
///
/// The runner has the same helper. It is private, and the terminal must apply
/// the same rule, so the vector is wrapped here too. A missing tool refuses the
/// terminal rather than drop the control.
fn with_no_new_privs(
    rules: &crate::sandbox::Rules,
    available: bool,
    argv: &[String],
) -> Result<Vec<String>> {
    if !rules.no_new_privs {
        return Ok(argv.to_vec());
    }
    if !available {
        return Err(AerieError::Config(
            "the sandbox needs `setpriv --no-new-privs` and util-linux is not installed, so the terminal does not open"
                .to_owned(),
        ));
    }
    let mut wrapped = Vec::with_capacity(argv.len() + 3);
    wrapped.push("setpriv".to_owned());
    wrapped.push("--no-new-privs".to_owned());
    wrapped.push("--".to_owned());
    wrapped.extend_from_slice(argv);
    Ok(wrapped)
}

/// Returns true when `setsid` from util-linux is on this host.
fn setsid_available() -> bool {
    static SETSID: OnceLock<bool> = OnceLock::new();
    *SETSID.get_or_init(|| {
        std::process::Command::new("setsid")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Copies one descriptor for a child or for the size call.
fn clone_fd(fd: &OwnedFd) -> Result<OwnedFd> {
    fd.try_clone()
        .map_err(|e| AerieError::Config(format!("copy the terminal descriptor: {e}")))
}

/// Reads the master until the terminal closes.
///
/// The thread ends when the channel closes or when the pty reports `EIO`, which
/// is the normal end of a terminal. It sends one empty chunk for a normal end.
fn read_loop(
    mut reader: std::fs::File,
    sink: mpsc::UnboundedSender<std::result::Result<Vec<u8>, String>>,
) {
    use std::io::Read as _;
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => {
                let _ = sink.send(Ok(Vec::new()));
                return;
            }
            Ok(read) => {
                if sink.send(Ok(buffer[..read].to_vec())).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if closed_by_peer(&error) => {
                let _ = sink.send(Ok(Vec::new()));
                return;
            }
            Err(error) => {
                let _ = sink.send(Err(error.to_string()));
                return;
            }
        }
    }
}

/// Returns true when the error means that the other side of the pty closed.
///
/// Linux reports `EIO` on a master read after the last slave closes. It is the
/// normal end of a terminal, not a failure.
fn closed_by_peer(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error())
}

/// Waits until the terminal process is the leader of its own session.
///
/// `setsid` calls `setsid(2)` in the child. The call is asynchronous with
/// respect to the agent, so a kill or a close that arrives first would name a
/// group that does not exist yet. The wait makes the guarantee true before the
/// terminal is announced: the group identifier equals the process identifier,
/// so one group kill reaches the whole terminal tree.
async fn wait_for_session(pid: u32) -> bool {
    use rustix::process::{Pid, getpgid};
    let Some(pid) = Pid::from_raw(i32::try_from(pid).unwrap_or_default()) else {
        return false;
    };
    for _ in 0..100 {
        if getpgid(Some(pid)).is_ok_and(|group| group == pid) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    false
}

/// Kills the process group of a terminal.
///
/// The group kill covers the tree. The process kill is insurance: it reaches
/// the leader even when the group is not there yet.
fn kill_group(pid: u32) -> std::io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process, kill_process_group};
    let Some(pid) = Pid::from_raw(i32::try_from(pid).unwrap_or_default()) else {
        return Ok(());
    };
    let group = kill_process_group(pid, Signal::KILL);
    let single = kill_process(pid, Signal::KILL);
    group.or(single).map_err(std::io::Error::from)
}

/// Appends one audit row.
async fn audit(
    store: &aerie_store::Store,
    machine_id: &str,
    action: &str,
    detail: &serde_json::Value,
) -> Result<String> {
    aerie_store::append_audit(store.pool(), None, Some(machine_id), action, detail).await
}

/// Records a refusal. A failed row does not replace the refusal.
async fn audit_refused(
    store: &aerie_store::Store,
    machine_id: &str,
    terminal_id: &str,
    error: &AerieError,
) {
    if let Err(write) = audit(
        store,
        machine_id,
        "pty.refused",
        &json!({"terminal_id": terminal_id, "reason": error.message()}),
    )
    .await
    {
        tracing::warn!(error = %write, "audit row for pty.refused failed");
    }
}

/// Records the close of a terminal with its duration.
async fn audit_close(
    store: &aerie_store::Store,
    machine_id: &str,
    terminal_id: &str,
    started: Instant,
) {
    if let Err(error) = audit(
        store,
        machine_id,
        "pty.close",
        &json!({"terminal_id": terminal_id, "duration_ms": millis(started)}),
    )
    .await
    {
        tracing::warn!(error = %error, "audit row for pty.close failed");
    }
}

/// Returns the elapsed milliseconds, saturated.
fn millis(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_policy::Capability;
    use aerie_protocol::Envelope;
    use aerie_protocol::messages::Payload;
    use std::time::Duration;

    const BUNDLE: &str = r#"{
      "bundle": "test",
      "version": "1.0.0",
      "mode": "allow_all",
      "path_roots": ["/tmp"]
    }"#;

    fn bundle() -> PolicyBundle {
        PolicyBundle::from_json(BUNDLE).unwrap()
    }

    fn caps() -> CapabilitySet {
        let mut set = CapabilitySet::baseline();
        set.insert(Capability::ProcExecWrite);
        set.insert(Capability::ProcExecRead);
        set
    }

    const GRANT_SEED: [u8; 32] = [9u8; 32];

    /// The hub key that the fixture signs with. The agent never has this.
    fn signing_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&GRANT_SEED)
    }

    /// Returns the public half, in hex, that the fixture machine pins.
    fn pinned_public() -> String {
        aerie_core::hash::hex_encode(signing_key().verifying_key().as_bytes())
    }

    fn pinned_id() -> String {
        aerie_store::hub_keys::identifier(&pinned_public())
    }

    async fn fixture() -> (aerie_store::Store, tempfile::TempDir, AgentConfig, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        // The machine pins the public key and holds no private one.
        crate::pinned::save(
            dir.path(),
            &crate::pinned::PinnedKey {
                key_id: pinned_id(),
                public_key: pinned_public(),
            },
        )
        .unwrap();
        let machine = "machine-1".to_owned();
        aerie_store::test_support::insert_machine(store.pool(), &machine).await;
        let config = AgentConfig {
            data_dir: Some(dir.path().to_path_buf()),
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            egress: crate::egress::EgressMode::Off,
            clients: crate::config::ClientsConfig {
                pty: true,
                files: false,
                ..crate::config::ClientsConfig::default()
            },
            ..AgentConfig::default()
        };
        (store, dir, config, machine)
    }

    fn spec(dir: &std::path::Path, program: &str, read_only: bool) -> PtySpec {
        PtySpec {
            terminal_id: "t1".to_owned(),
            argv: vec![program.to_owned()],
            cwd: dir.to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            read_only,
            grant: None,
        }
    }

    fn spec_argv(dir: &std::path::Path, argv: &[&str], read_only: bool) -> PtySpec {
        PtySpec {
            terminal_id: "t1".to_owned(),
            argv: argv.iter().map(|part| (*part).to_owned()).collect(),
            cwd: dir.to_string_lossy().into_owned(),
            cols: 80,
            rows: 24,
            read_only,
            grant: None,
        }
    }

    async fn audit_rows(store: &aerie_store::Store) -> Vec<(String, serde_json::Value)> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT action, detail_json FROM audit_events ORDER BY id")
                .fetch_all(store.pool())
                .await
                .unwrap();
        rows.into_iter()
            .map(|(action, detail)| (action, serde_json::from_str(&detail).unwrap()))
            .collect()
    }

    /// Builds one signed grant for an exact command line on the machine.
    fn signed_grant(
        id: &str,
        machine: &str,
        argv: &[&str],
        expiry: i64,
        key: &ed25519_dalek::SigningKey,
    ) -> aerie_policy::grant::ApprovalGrant {
        let argv: Vec<String> = argv.iter().map(|part| (*part).to_owned()).collect();
        let body = aerie_policy::grant::GrantBody {
            approval_id: id.to_owned(),
            machine_id: machine.to_owned(),
            action_hash: aerie_policy::grant::action_hash(&argv),
            approver_user_id: aerie_core::UserId::new(),
            nonce: aerie_core::Nonce::new(),
            expires_at: expiry,
            single_use: true,
        };
        aerie_policy::grant::ApprovalGrant::sign(key, &pinned_id(), body).unwrap()
    }

    /// Builds one valid grant that expires in five minutes.
    fn valid_grant(machine: &str, argv: &[&str]) -> aerie_policy::grant::ApprovalGrant {
        signed_grant(
            "grant-1",
            machine,
            argv,
            aerie_core::now_unix() + 300,
            &signing_key(),
        )
    }

    #[tokio::test]
    async fn a_terminal_is_refused_while_the_client_is_off() {
        let (store, dir, mut config, machine) = fixture().await;
        config.clients.pty = false;
        let error = gate(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            &spec(dir.path(), "/bin/cat", true),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(error.message().contains("clients.pty"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_destructive_command_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let error = gate(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            &spec(dir.path(), "/usr/bin/rm", true),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn an_r2_terminal_without_an_approval_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let error = gate(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            &spec(dir.path(), "/bin/sh", true),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(error.message().contains("needs a per-action approval"));
        assert!(
            error.message().contains("aerie-hub approve"),
            "the refusal says how to issue an approval"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_valid_grant_lets_an_r2_terminal_open() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(valid_grant(&machine, &["/bin/sh"]));
        let allowance = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap();
        assert_eq!(allowance.risk(), RiskClass::R2);
        assert_eq!(allowance.grant_id(), Some("grant-1"));
        assert!(
            !dir.path().join(USED_GRANTS_FILE).exists(),
            "the gate does not record the grant"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_with_no_machine_identifier_cannot_use_a_grant() {
        // The identifier comes from the identity on disk, not from the config.
        // When it was read from the config an enrolled agent had an empty one and
        // every approved job was refused with a message about the signature.
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(valid_grant(&machine, &["/bin/sh"]));
        let error = gate(&config, &bundle(), &caps(), &store, "", &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("machine identifier"),
            "the refusal must name the identifier and not the signature: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_grant_for_another_machine_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(valid_grant("machine-2", &["/bin/sh"]));
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert_eq!(
            error.message(),
            "the approval was issued for another machine"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_grant_for_another_command_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec_argv(dir.path(), &["/bin/sh", "trusted.sh"], true);
        request.grant = Some(valid_grant(&machine, &["/bin/sh", "untrusted.sh"]));
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert_eq!(error.message(), "the approval is for another command");
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_grant_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(signed_grant(
            "grant-1",
            &machine,
            &["/bin/sh"],
            aerie_core::now_unix() - 1,
            &signing_key(),
        ));
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("expired"),
            "the refusal names the expiry: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_grant_with_a_bad_signature_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(signed_grant(
            "grant-1",
            &machine,
            &["/bin/sh"],
            aerie_core::now_unix() + 300,
            // A key this machine never pinned. The agent has no private key of
            // its own, so this is the most it could ever do.
            &ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]),
        ));
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("not signed by this hub"),
            "{}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_welcome_capability_lets_an_approved_r2_terminal_open() {
        let (store, dir, config, machine) = fixture().await;
        let grant = valid_grant(&machine, &["/bin/sh"]);
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(grant.clone());
        let with = crate::transport::capabilities_from_welcome(&[
            "proc.exec.read".to_owned(),
            "proc.exec.write".to_owned(),
        ]);
        let allowance = gate(&config, &bundle(), &with, &store, &machine, &request)
            .await
            .unwrap();
        assert_eq!(allowance.risk(), RiskClass::R2);
        assert_eq!(allowance.grant_id(), Some("grant-1"));

        let without = crate::transport::capabilities_from_welcome(&["proc.exec.read".to_owned()]);
        let error = gate(&config, &bundle(), &without, &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("proc.exec.write"),
            "the refusal names the missing capability: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_r3_terminal_is_refused_even_with_an_approval() {
        let (store, dir, config, machine) = fixture().await;
        // `sudo` is R3 and an unknown command is also R2, so the link gives a
        // real file with an R3 name.
        let privileged = dir.path().join("sudo");
        std::os::unix::fs::symlink("/bin/true", &privileged).unwrap();
        let shell = privileged.to_string_lossy().into_owned();
        let mut request = spec(dir.path(), &shell, true);
        request.grant = Some(valid_grant(&machine, &[&shell]));
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("critical"),
            "the refusal names the class: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn opening_an_r2_terminal_records_the_grant() {
        let (store, dir, config, machine) = fixture().await;
        let grant = valid_grant(&machine, &["/bin/sh"]);
        let mut request = spec(dir.path(), "/bin/sh", true);
        request.grant = Some(grant);
        let (sink, _frames) = tokio::sync::mpsc::unbounded_channel();
        let (handle, task) = open(&config, &bundle(), &caps(), &store, &machine, request, sink)
            .await
            .unwrap();
        handle.close().unwrap();
        task.await.unwrap();
        let used = std::fs::read_to_string(dir.path().join(USED_GRANTS_FILE)).unwrap();
        assert_eq!(used, "grant-1\n");
        let mode = std::fs::metadata(dir.path().join(USED_GRANTS_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the used grant file is private");
        let rows = audit_rows(&store).await;
        let open_row = rows
            .iter()
            .find(|(action, _)| action == "pty.open")
            .expect("the open wrote an audit row");
        assert_eq!(open_row.1["grant_id"], "grant-1");
        store.close().await;
    }

    #[tokio::test]
    async fn a_replayed_grant_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let grant = valid_grant(&machine, &["/bin/sh"]);
        let mut first = spec(dir.path(), "/bin/sh", true);
        first.grant = Some(grant.clone());
        let (sink, _frames) = tokio::sync::mpsc::unbounded_channel();
        let (handle, task) = open(&config, &bundle(), &caps(), &store, &machine, first, sink)
            .await
            .unwrap();
        handle.close().unwrap();
        task.await.unwrap();

        let mut second = spec(dir.path(), "/bin/sh", true);
        second.grant = Some(grant);
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &second)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.message().contains("already used"),
            "the refusal names the replay: {}",
            error.message()
        );

        let (sink, _frames) = tokio::sync::mpsc::unbounded_channel();
        let error = open(&config, &bundle(), &caps(), &store, &machine, second, sink)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn a_directory_outside_the_roots_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let mut request = spec(dir.path(), "/bin/cat", true);
        request.cwd = "/".to_owned();
        let error = gate(&config, &bundle(), &caps(), &store, &machine, &request)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn a_relative_command_is_refused() {
        let (store, dir, config, machine) = fixture().await;
        let error = gate(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            &spec(dir.path(), "cat", true),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_only_terminal_opens_echoes_and_closes() {
        let (store, dir, config, machine) = fixture().await;
        let (sink, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let (handle, task) = open(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            spec(dir.path(), "/bin/cat", true),
            sink,
        )
        .await
        .unwrap();
        assert_eq!(handle.terminal_id(), "t1");
        assert!(handle.read_only());

        let opened = drain(&mut frames);
        assert!(matches!(opened[0], Payload::PtyOpened(_)));
        assert!(
            handle.input(b"hello\n".to_vec()).is_err(),
            "a read-only terminal refuses input"
        );
        handle.close().unwrap();
        task.await.unwrap();

        let rows = audit_rows(&store).await;
        let actions: Vec<&str> = rows.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(actions, ["pty.open", "pty.close"]);
        let (_, opened) = &rows[0];
        assert_eq!(opened["argv_len"], 1);
        assert_eq!(opened["cwd"], dir.path().to_string_lossy().as_ref());
        assert!(
            opened.get("argv").is_none(),
            "the vector must not be logged"
        );
        assert!(rows[1].1["duration_ms"].is_u64());
        store.close().await;
    }

    #[tokio::test]
    async fn a_writable_terminal_echoes_input() {
        let (store, dir, config, machine) = fixture().await;
        let (sink, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let (handle, task) = open(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            spec(dir.path(), "/bin/cat", false),
            sink,
        )
        .await
        .unwrap();
        handle.input(b"hello from aerie\n".to_vec()).unwrap();
        let mut output = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let frame = tokio::time::timeout_at(deadline, frames.recv())
                .await
                .expect("the terminal answers")
                .expect("the terminal keeps its sink");
            let envelope = Envelope::from_bytes(frame.as_bytes()).unwrap();
            match envelope.message {
                Payload::PtyOutput(chunk) => {
                    output.extend(aerie_core::hash::hex_decode(&chunk.data_hex).unwrap());
                }
                Payload::PtyOpened(_) => {}
                _ => break,
            }
            if String::from_utf8_lossy(&output).contains("hello from aerie") {
                break;
            }
        }
        handle.close().unwrap();
        task.await.unwrap();
        assert!(
            String::from_utf8_lossy(&output).contains("hello from aerie"),
            "the terminal echoed the input"
        );
        let rows = audit_rows(&store).await;
        for (_, detail) in rows {
            let text = detail.to_string();
            assert!(
                !text.contains("hello from aerie"),
                "the audit must not hold the keystrokes or the output"
            );
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_closed_client_is_refused_and_recorded() {
        let (store, dir, mut config, machine) = fixture().await;
        config.clients.pty = false;
        let (sink, _frames) = tokio::sync::mpsc::unbounded_channel();
        let error = open(
            &config,
            &bundle(),
            &caps(),
            &store,
            &machine,
            spec(dir.path(), "/bin/cat", true),
            sink,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        let rows = audit_rows(&store).await;
        assert_eq!(rows[0].0, "pty.refused");
        store.close().await;
    }

    fn drain(frames: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Vec<Payload> {
        let mut payloads = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let envelope = Envelope::from_bytes(frame.as_bytes()).unwrap();
            payloads.push(envelope.message);
        }
        payloads
    }
}
