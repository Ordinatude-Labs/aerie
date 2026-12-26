//! The job runner.
//!
//! A job is an argument vector, never a shell string, so there is no quoting to
//! get wrong and no second parse. The runner:
//!
//! 1. Classifies the vector and asks the policy engine.
//! 2. Refuses anything that needs an approval the caller does not hold. An R2
//!    or R3 action needs a signed grant for this machine and this exact vector,
//!    and the grant is spent once on this machine.
//! 3. Starts the process in its own group, so a cancel kills the whole tree.
//! 4. Enforces a wall-clock timeout.
//! 5. Streams output to the store, with the hybrid inline and spill rule.
//!
//! The runner holds no secrets. The environment is passed in by the caller and
//! never includes the agent's own secret or a provider key.

use std::process::Stdio;
use std::time::{Duration, Instant};

use aerie_core::{AerieError, Result};
use aerie_policy::{Classified, Decision, PolicyBundle, PolicyEngine, Request, RiskClass};
use aerie_store::jobs::{self, JobStatus, Stream};
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::config::AgentConfig;
use crate::transport::Cancel;

/// The result of one job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunOutcome {
    /// The exit code, when the process ended on its own.
    pub exit_code: Option<i32>,
    /// The signal, when the process was killed.
    pub signal: Option<i32>,
    /// True when the timeout killed the process.
    pub timed_out: bool,
    /// True when a cancel killed the process.
    pub cancelled: bool,
    /// The number of output chunks recorded.
    pub chunks: u64,
    /// The wall-clock duration in milliseconds.
    pub duration_ms: u64,
}

/// Checks the policy for a job without running it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the policy refuses the action, and
/// [`AerieError::Internal`] when the engine has no decision for the class.
pub fn authorise(
    config: &AgentConfig,
    machine_id: &str,
    bundle: &PolicyBundle,
    capabilities: &aerie_policy::CapabilitySet,
    argv: &[String],
    grant: Option<&aerie_policy::grant::ApprovalGrant>,
) -> Result<(Decision, RiskClass)> {
    let engine = PolicyEngine::new(bundle, capabilities);
    let classified = engine.classify(argv)?;
    match &classified {
        Classified::HardDeny(reason) => Ok((Decision::deny(reason.clone(), true), RiskClass::R3)),
        Classified::Class(risk) => {
            let decision = engine.decide(&Request {
                argv,
                capability: aerie_policy::exec_capability(*risk),
            })?;
            // A destructive action needs a grant for this machine, this exact
            // vector, and this time. A grant is spent on this machine before
            // the job may run.
            if risk.always_needs_approval() {
                // A command can face two obstacles: a capability this machine
                // does not hold, and a grant for this exact action. Naming one
                // and not the other sends the operator on a path that cannot
                // succeed, which is the defect that let an approved job be
                // refused with advice that never worked. Both are named, and
                // the capability comes first because a grant cannot supply it.
                // `decide` answers `ask` for a class that needs an approval,
                // which is the grant's job, and `deny` for a capability this
                // machine does not hold, which no grant can supply. Only the
                // second one survives a valid grant.
                if decision.is_denied() {
                    if grant.is_none() {
                        return Ok((
                            Decision::deny(
                                format!(
                                    "{}: {}. It also needs a per-action approval; run \
                                     `aerie-hub approve --machine {machine_id}` for this exact \
                                     command, and grant the missing capability to this machine \
                                     first",
                                    risk.label(),
                                    decision.reason()
                                ),
                                false,
                            ),
                            *risk,
                        ));
                    }
                    return Ok((decision, *risk));
                }
                let Some(grant) = grant else {
                    return Ok((
                        Decision::deny(
                            format!(
                                "{} needs a per-action approval, and this job carries none; run \
                                 `aerie-hub approve --machine {machine_id}` for this exact command \
                                 and dispatch the job again",
                                risk.label()
                            ),
                            false,
                        ),
                        *risk,
                    ));
                };
                if let Err(error) = spend_grant(config, machine_id, argv, grant) {
                    return Ok((
                        Decision::deny(
                            format!(
                                "{} needs a per-action approval: {}",
                                risk.label(),
                                error.message()
                            ),
                            false,
                        ),
                        *risk,
                    ));
                }
                return Ok((
                    Decision::allow(format!(
                        "{} runs with an approval that this machine spent for this command",
                        risk.label()
                    )),
                    *risk,
                ));
            }
            Ok((decision, *risk))
        }
    }
}

/// Verifies one grant for this machine, this command, and this time, then
/// spends its identifier on this machine.
///
/// The terminal transport holds the only implementation of the check, so this
/// path shares it: the same signature, the same machine, the same vector, and
/// the same used-grants record. A grant that fails a check is not spent.
#[cfg(unix)]
fn spend_grant(
    config: &AgentConfig,
    machine_id: &str,
    argv: &[String],
    grant: &aerie_policy::grant::ApprovalGrant,
) -> Result<()> {
    crate::transport::pty::verify_grant(config, machine_id, argv, grant)?;
    crate::transport::pty::record_grant(config, &grant.body.approval_id)
}

/// Refuses a grant on a platform that does not build the terminal transport.
///
/// No code on this platform verifies the signature, so the check fails closed.
#[cfg(not(unix))]
fn spend_grant(
    _config: &AgentConfig,
    _machine_id: &str,
    _argv: &[String],
    _grant: &aerie_policy::ApprovalGrant,
) -> Result<()> {
    Err(AerieError::PolicyDenied(
        "this platform cannot verify an approval grant".to_owned(),
    ))
}

/// One event that the runner reports as it happens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RunnerEvent {
    /// The process started.
    Started {
        /// The leader process identifier.
        pid: u32,
    },
    /// One output chunk, in order within its stream.
    Chunk {
        /// The sequence number within the stream.
        seq: u64,
        /// The stream.
        stream: Stream,
        /// The bytes as they arrived, with any secret value removed.
        data: Vec<u8>,
        /// True when a secret value was removed from this chunk.
        redacted: bool,
    },
}

/// A sink for the events of a running job.
///
/// The hub needs the chunks as they arrive. The local store needs them too, so
/// the runner always records and only reports when a sink is present.
pub type EventSink = tokio::sync::mpsc::UnboundedSender<RunnerEvent>;

/// The facts a caller supplies for one job.
pub struct JobSpec<'a> {
    /// The enrolled machine identifier.
    pub machine_id: &'a str,
    /// The directory to run in, when the caller asked for one. A local run
    /// leaves this empty and the first allowed root is used.
    pub cwd: Option<&'a str>,
    /// The directory that holds spilled output.
    pub spill_root: &'a std::path::Path,
    /// The agent data directory, which holds the held jobs.
    pub data_dir: &'a std::path::Path,
    /// The command and its arguments. No shell is involved.
    pub argv: &'a [String],
    /// The wall-clock limit.
    pub timeout: Duration,
    /// How to isolate the job from the network.
    pub egress: crate::egress::EgressMode,
    /// The network policy for the job.
    pub network_policy: aerie_policy::NetworkPolicy,
    /// The approved egress allowlist. An `allowlist` policy needs this value,
    /// and a missing value refuses the job.
    pub allowlist: Option<&'a crate::nft::Allowlist>,
    /// The job identifier. The hub assigns one; a local run gets a new one.
    pub job_id: Option<&'a str>,
    /// The signed approval for an R2 or R3 action. A local run has none.
    pub grant: Option<&'a aerie_policy::grant::ApprovalGrant>,
    /// Where the events go, when a caller is watching.
    pub sink: Option<&'a EventSink>,
    /// The container request: `None` runs the job as a process, `Some("")` asks
    /// for the agent's default image, and `Some(image)` asks for that image. The
    /// agent decides; an image its allowlist does not name is refused.
    pub container: Option<&'a str>,
    /// The cancel signal, with the reason when one arrives.
    ///
    /// The runner kills the process group for every reason. An
    /// [`Cancel::Unclassified`] value freezes the group first.
    pub cancel: Option<&'a tokio::sync::watch::Receiver<Option<Cancel>>>,
    /// The secrets the owner allowed for this job, with their values.
    ///
    /// An `fd` value goes onto an inherited descriptor whose number the child reads from the
    /// variable the declaration names; the descriptor keeps the number the kernel gave it, so
    /// no `pre_exec` and no `unsafe` is involved. A `stdin` value is written to the child's
    /// standard input, which is a pipe and touches no disk. A `file` value goes into a `0600`
    /// file under the data directory and the child reads the path from the variable the
    /// declaration names; the file is deleted when the job ends and on every refusal path.
    pub secrets: &'a [(aerie_protocol::messages::JobSecret, String)],
}

/// The names a process can read from its environment.
///
/// The name reaches `Command::env`, so a value that is not a name would either be ignored or
/// refused by the child's loader, and the failure would look like a missing secret rather than
/// a mistake in the declaration.
fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One value that the child reads, as the environment tells it where to look.
#[derive(Clone, Debug)]
enum SecretSource {
    /// A `0600` file, whose path the child reads.
    Path(std::path::PathBuf),
    /// An inherited descriptor, whose number the child reads.
    Number(i32),
}

impl SecretSource {
    /// Returns the text the child sees in the variable.
    fn value(&self) -> std::ffi::OsString {
        match self {
            Self::Path(path) => path.clone().into_os_string(),
            Self::Number(number) => number.to_string().into(),
        }
    }
}

/// The descriptors that hold the descriptor-scoped secrets of one job.
///
/// The read end of a pipe is created **without** `CLOEXEC`, which is what makes it survive
/// `exec`: the child inherits the descriptor and reads the value from the number the variable
/// names. Plan 7.21's first preference is exactly this, and it needs no `unsafe` and no
/// `pre_exec` — the descriptor keeps whatever number the kernel gave it, and the child is told
/// what that number is instead of being made to guess 3.
///
/// The value is written and the write end closed before the spawn, so the child reads the value
/// and then an end of file. The read end stays open here until the child exists, and is closed
/// as soon as it does, so a child that outlives the job holds the only copy.
#[derive(Default)]
struct SecretDescriptors {
    #[cfg(unix)]
    readers: Vec<rustix::fd::OwnedFd>,
}

impl SecretDescriptors {
    /// The largest value a pipe carries without the write blocking before the child exists.
    ///
    /// A pipe holds 64 KiB on Linux, and this is a quarter of it: a value that needed more would
    /// be a file, not a password or a token.
    const MAX: usize = 16 * 1024;

    /// Writes one value and returns the descriptor number the child will read.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a value larger than [`Self::MAX`], and
    /// [`AerieError::Storage`] when the pipe cannot be created or written.
    #[cfg(unix)]
    fn write(&mut self, value: &str) -> Result<i32> {
        use std::io::Write as _;
        use std::os::fd::AsRawFd as _;
        if value.len() > Self::MAX {
            return Err(AerieError::Invalid(format!(
                "a descriptor secret is at most {} bytes; use the file scope for a larger value",
                Self::MAX
            )));
        }
        // A plain `pipe()` leaves the descriptors inheritable, which the exec needs: the child
        // reads the secret from its descriptor number. Both ends are owned descriptors, so neither
        // can leak past this function. macOS has no `pipe2`, so this is the one call every Unix
        // shares.
        let (reader, writer) = rustix::pipe::pipe()
            .map_err(|e| AerieError::Storage(format!("create the secret pipe: {e}")))?;
        let mut sink = std::fs::File::from(writer);
        sink.write_all(value.as_bytes())
            .and_then(|()| sink.flush())
            .map_err(|e| AerieError::Storage(format!("write the secret: {e}")))?;
        // Closing the write end before the spawn is what tells the child when to stop reading.
        drop(sink);
        let number = reader.as_raw_fd();
        self.readers.push(reader);
        Ok(number)
    }

    /// Refuses a descriptor secret where inherited descriptors are not built.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] naming the missing scope.
    #[cfg(not(unix))]
    fn write(&mut self, _value: &str) -> Result<i32> {
        let _ = &self;
        Err(AerieError::Config(
            "descriptor-scoped secrets are not built for this platform".to_owned(),
        ))
    }
}

/// The `0600` files that hold the file-scoped secrets of one job.
///
/// The directory is `secret-files` under the data directory, mode `0700`, and every file is
/// removed when this value is dropped — which is when the job ends, whatever the exit path.
#[derive(Default)]
struct SecretFiles {
    paths: Vec<std::path::PathBuf>,
}

impl SecretFiles {
    /// Writes one value and returns the path the child will read.
    #[cfg(unix)]
    fn write(&mut self, data_dir: &std::path::Path, value: &str) -> Result<std::path::PathBuf> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        use std::os::unix::fs::PermissionsExt;
        let base = data_dir.join("secret-files");
        std::fs::create_dir_all(&base)
            .map_err(|e| AerieError::Storage(format!("create {}: {e}", base.display())))?;
        std::fs::set_permissions(&base, PermissionsExt::from_mode(0o700))
            .map_err(|e| AerieError::Storage(format!("set the mode of {}: {e}", base.display())))?;
        let path = base.join(uuid::Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| AerieError::Storage(format!("open {}: {e}", path.display())))?;
        file.write_all(value.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
        self.paths.push(path.clone());
        Ok(path)
    }

    /// Refuses a file secret where private file modes are not built.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] naming the missing scope.
    #[cfg(not(unix))]
    fn write(&mut self, _data_dir: &std::path::Path, _value: &str) -> Result<std::path::PathBuf> {
        let _ = &self;
        Err(AerieError::Config(
            "file-scoped secrets are not built for this platform".to_owned(),
        ))
    }
}

impl Drop for SecretFiles {
    fn drop(&mut self) {
        for path in &self.paths {
            if let Err(error) = std::fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, path = %path.display(), "a secret file was not removed");
            }
        }
    }
}

/// The exit status that the limit script returns when a limit cannot be set.
#[cfg(unix)]
const LIMIT_FAILED: &str = " || exit 125";

/// The shell that runs the limit script.
///
/// `bash` sets all four limits. A POSIX shell may refuse `ulimit -u`, and a
/// limit that cannot be set stops the job, so `bash` is used when it is there.
#[cfg(unix)]
fn limit_shell() -> &'static str {
    ["/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
        .unwrap_or("sh")
}

/// Appends one `ulimit` line to the limit script.
#[cfg(unix)]
fn push_limit(script: &mut String, flag: &str, value: u64) {
    script.push_str("ulimit ");
    script.push_str(flag);
    script.push(' ');
    script.push_str(&value.to_string());
    script.push_str(LIMIT_FAILED);
    script.push_str("; ");
}

/// Wraps a job vector in the script that applies the sandbox limits.
///
/// The script is a constant plus numbers from the config, and the argv arrives
/// as positional parameters, so no caller data is interpolated into shell text.
/// Each limit line stops the job when the host cannot set the limit.
///
/// The limit script is the safe part of the rule set. Seccomp is still absent.
/// Config validation already refuses `no_new_privs` set to false, so this
/// function does not repeat that check.
#[cfg(unix)]
fn with_limits(rules: &crate::sandbox::Rules, argv: &[String]) -> Vec<String> {
    let mut script = String::new();
    if let Some(seconds) = rules.cpu_seconds {
        push_limit(&mut script, "-t", seconds);
    }
    if let Some(bytes) = rules.memory_bytes {
        // `ulimit -v` takes kilobytes.
        push_limit(&mut script, "-v", (bytes / 1024).max(1));
    }
    if let Some(files) = rules.open_files {
        push_limit(&mut script, "-n", files);
    }
    if let Some(processes) = rules.processes {
        push_limit(&mut script, "-u", processes);
    }
    script.push_str("exec \"$@\"");
    let mut limited = vec![
        limit_shell().to_owned(),
        "-c".to_owned(),
        script,
        "aerie-job".to_owned(),
    ];
    limited.extend_from_slice(argv);
    limited
}

/// Returns the vector unchanged where rlimits do not exist.
#[cfg(not(unix))]
fn with_limits(_rules: &crate::sandbox::Rules, argv: &[String]) -> Vec<String> {
    // [`crate::sandbox::enforcement`] reports that no part of this control is
    // present on another platform.
    argv.to_vec()
}

/// Wraps a launch vector so that the job cannot gain privilege.
///
/// The prefix is `setpriv --no-new-privs -- <rest>`, and it sits outside the
/// namespace wrapper, so the flag applies to the whole job tree. `setpriv`
/// takes no caller data, so the vector stays positional.
///
/// A job is refused when the tool is absent. A job that runs without
/// `no_new_privs` breaks the sandbox contract, so the runner must not drop the
/// control and continue.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the rules ask for `no_new_privs` and
/// `setpriv` is not on the host.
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
            "the sandbox needs `setpriv --no-new-privs` and util-linux is not installed, so the job does not run"
                .to_owned(),
        ));
    }
    let mut wrapped: Vec<String> = Vec::with_capacity(argv.len() + 3);
    wrapped.push("setpriv".to_owned());
    wrapped.push("--no-new-privs".to_owned());
    wrapped.push("--".to_owned());
    wrapped.extend_from_slice(argv);
    Ok(wrapped)
}

/// True when the wait failed because the child was already collected.
///
/// `ECHILD` is 10 on Linux and on the BSDs. It is compared by number rather than by
/// `ErrorKind`, because `ErrorKind` has no name for it and matching on
/// `Uncategorized` would catch every unnamed error.
fn reaped_elsewhere(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(10)
}

/// Builds the job process with the clean environment and its own group, and starts it.
///
/// The caller drops the descriptors and feeds standard input once this returns, because the
/// child only has its copies after a successful spawn.
fn spawn_job(
    launch: &[String],
    cwd: &str,
    prepared: &PreparedSecrets,
    argv: &[String],
) -> Result<tokio::process::Child> {
    let mut command = tokio::process::Command::new(&launch[0]);
    command
        .args(&launch[1..])
        .current_dir(cwd)
        .stdin(if prepared.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A clean environment: the job gets PATH and HOME only, plus whatever the
    // caller added. The agent never passes its own secret down.
    command.env_clear();
    if let Ok(path) = std::env::var("PATH") {
        command.env("PATH", path);
    }
    if let Ok(home) = std::env::var("HOME") {
        command.env("HOME", home);
    }
    for (name, source) in &prepared.env {
        command.env(name, source.value());
    }

    #[cfg(unix)]
    {
        // Own process group, so a cancel or a timeout can kill the whole tree.
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        // A new process group, so `taskkill /T` reaches the whole tree.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    // The sweep stands still from here until the leader is registered, because a leader that leads
    // its own group looks like a daemon to it until then.
    #[cfg(unix)]
    crate::daemon::spawning();
    let spawned = command.spawn();
    #[cfg(unix)]
    if spawned.is_err() {
        crate::daemon::spawned();
    }
    let child = spawned.map_err(|e| AerieError::Storage(format!("spawn {}: {e}", argv[0])))?;
    // Recorded before the child can run, so a process that appears later and is a
    // direct child of this agent is one the kernel handed over and not one of
    // ours (see [`crate::daemon`]).
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            crate::daemon::adopt(pid);
        }
        crate::daemon::spawned();
    }
    Ok(child)
}

/// Writes a stdin secret down the pipe and closes it, so the child reads the value then EOF.
fn pipe_stdin(child: &mut tokio::process::Child, value: Option<String>) {
    if let Some(value) = value
        && let Some(mut pipe) = child.stdin.take()
    {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt as _;
            let _ = pipe.write_all(value.as_bytes()).await;
            let _ = pipe.write_all(b"\n").await;
            let _ = pipe.shutdown().await;
        });
    }
}

/// Checks the policy, the artefacts, and the machine before any row claims the job started.
#[allow(clippy::too_many_arguments)]
async fn preflight(
    config: &AgentConfig,
    bundle: &PolicyBundle,
    capabilities: &aerie_policy::CapabilitySet,
    store: &aerie_store::Store,
    machine_id: &str,
    argv: &[String],
    grant: Option<&aerie_policy::grant::ApprovalGrant>,
    job_id: &str,
) -> Result<RiskClass> {
    let (decision, risk) = authorise(config, machine_id, bundle, capabilities, argv, grant)?;
    if !decision.is_allowed() {
        tracing::warn!(reason = decision.reason(), "job refused by policy");
        // No started row is written, so a reader can tell a job that never ran
        // from a job that stopped.
        audit(
            store,
            machine_id,
            "job.refused",
            &json!({"job_id": job_id, "reason": decision.reason()}),
        )
        .await?;
        return Err(AerieError::PolicyDenied(decision.reason().to_owned()));
    }
    // The hub checked a verified artefact at queue time. A file can change
    // between that check and this run, so check the same files again.
    if risk == RiskClass::R3 {
        aerie_store::artefacts::check_all(store.pool(), argv).await?;
    }
    jobs::ensure_local_machine(store.pool(), machine_id).await?;
    Ok(risk)
}

/// Chooses the container boundary or the process sandbox for this job.
#[allow(clippy::too_many_arguments)]
fn select_launch(
    config: &AgentConfig,
    container: Option<&str>,
    cwd: &str,
    argv: &[String],
    job_id: &str,
    network_policy: aerie_policy::NetworkPolicy,
    egress: crate::egress::EgressMode,
    allowlist: Option<&crate::nft::Allowlist>,
) -> Result<(Vec<String>, Option<&'static str>)> {
    match container {
        Some(requested) => {
            let requested = if requested.is_empty() {
                None
            } else {
                Some(requested)
            };
            let (launch, binary) =
                container_launch(config, requested, cwd, argv, job_id, network_policy)?;
            Ok((launch, Some(binary)))
        }
        None => Ok((
            sandbox_launch(config, egress, network_policy, allowlist, argv)?,
            None,
        )),
    }
}

/// Runs a job and records it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the policy refuses the action.
pub async fn run(
    config: &AgentConfig,
    bundle: &PolicyBundle,
    capabilities: &aerie_policy::CapabilitySet,
    store: &aerie_store::Store,
    spec: &JobSpec<'_>,
) -> Result<RunOutcome> {
    let JobSpec {
        machine_id,
        spill_root,
        data_dir,
        argv,
        timeout,
        job_id,
        grant,
        sink,
        cancel,
        egress,
        network_policy,
        allowlist,
        cwd: spec_cwd,
        container,
        secrets,
    } = spec;
    // The identifier is resolved first, so a refusal can name the job even
    // though no job row exists.
    let job_id = job_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let risk = preflight(
        config,
        bundle,
        capabilities,
        store,
        machine_id,
        argv,
        *grant,
        &job_id,
    )
    .await?;

    // A remote job names its directory and the guard has already approved it.
    // A local run has no directory to honour, so the first allowed root is the
    // default, and an agent with no root runs where the service started.
    let owned_cwd = spec_cwd.map(str::to_owned).unwrap_or_else(|| {
        config
            .allowed_roots
            .first()
            .cloned()
            .unwrap_or_else(|| ".".to_owned())
    });
    let cwd = owned_cwd.as_str();

    // The classifier saw `argv`. The limit script and the egress wrapper are
    // added after the decision, so a job can never hide behind `sh` or
    // `unshare`.
    //
    // A container job gets none of those wrappers: the container is the boundary,
    // and `unshare`, `setpriv`, Landlock, and `bash` do not exist inside an
    // arbitrary image. The container's own flags carry the same controls, and the
    // image is checked against this agent's allowlist before anything starts —
    // here, before a job row says the work began.
    let (launch, container_binary) = select_launch(
        config,
        *container,
        cwd,
        argv,
        &job_id,
        *network_policy,
        *egress,
        *allowlist,
    )?;
    jobs::create_job(
        store.pool(),
        &jobs::NewJob {
            machine_id,
            conversation_id: None,
            argv,
            cwd,
            env_json: "{}",
            risk_class: risk.as_str(),
            network_policy: "none",
            requested_by: None,
            container: None,
            secrets_json: "[]",
        },
        &job_id,
    )
    .await?;
    jobs::mark_running(store.pool(), &job_id).await?;

    // Fail closed: the audit row is part of the guarantee, so a job does not
    // start when the row cannot be written. The detail holds the length of the
    // vector and the risk class, never the vector itself, because an argument
    // can hold a secret.
    audit(
        store,
        machine_id,
        "job.started",
        &json!({
            "job_id": job_id,
            "argv_len": argv.len(),
            "risk_class": risk.as_str(),
        }),
    )
    .await?;

    // The secrets are placed before the process exists: a stdin value becomes a pipe, and a
    // file value becomes a `0600` file whose path the child reads from the variable the
    // declaration names. Nothing of either reaches the argument vector or the environment.
    let mut prepared = prepare_secrets(data_dir, secrets)?;

    let started = Instant::now();
    let mut child = spawn_job(&launch, cwd, &prepared, argv)?;
    // The child has a copy of every descriptor now, so this one lets go of its own: a value
    // that nobody can read any more is the point of the scope.
    drop(prepared.descriptors);
    pipe_stdin(&mut child, prepared.stdin.take());

    let chunks = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    // The identifier is read before the wait, because a waited child reports
    // none. The process group identifier equals the leader identifier.
    let leader = child.id();
    if let Some(sink) = sink
        && let Some(pid) = leader
    {
        let _ = sink.send(RunnerEvent::Started { pid });
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // The streams end when the last writer closes them, and the last writer is
    // not always the job: a process that called `setsid` and was left behind
    // holds the pipe, so waiting for end of file waits for the daemon. The wait
    // is bounded instead — the leader exits, the streams get a short grace to
    // drain, and then they are abandoned, which is recorded. Without the bound a
    // job that leaves a daemon never finishes at all.
    let secret_values: Vec<String> = secrets.iter().map(|(_, value)| value.clone()).collect();
    // The readers are a task of their own rather than a future inside the race below. A freeze
    // stops the job's group and the owner may resume it, and a resumed process writing into a pipe
    // whose reader had been dropped would lose its output silently (§7.49.195). Everything the
    // readers need is owned, so nothing here borrows the child.
    let mut readers = tokio::spawn(pump(
        store.clone(),
        spill_root.to_path_buf(),
        job_id.clone(),
        stdout,
        stderr,
        std::sync::Arc::clone(&chunks),
        sink.cloned(),
        secret_values,
    ));
    // Three outcomes race: the streams end, the clock runs out, or the caller
    // cancels. Whichever wins, the process group is killed before the wait, so a
    // grandchild cannot keep the pipe open.
    #[cfg_attr(
        not(unix),
        allow(unused_mut, unused_variables, reason = "the freeze lane is Unix only")
    )]
    let (mut stopped, mut streams_abandoned, mut cancel_after) = race(
        &mut readers,
        &mut child,
        *timeout,
        (*cancel).cloned(),
        CancelFrom::Start,
    )
    .await?;
    let (next_stopped, next_abandoned) = settle_stop(
        config,
        store,
        data_dir,
        machine_id,
        &job_id,
        leader,
        *timeout,
        started,
        *network_policy,
        container_binary,
        stopped,
        streams_abandoned,
        &mut readers,
        &mut child,
        cancel_after.take(),
    )
    .await?;
    stopped = next_stopped;
    streams_abandoned = next_abandoned;
    // The readers end when the last writer to the pipes does: at once after a kill, and inside the
    // grace the watchdog allows for a job that left a process behind. Waiting for the handle here is
    // what makes a resumed job's tail part of what the job reported rather than a race with the
    // report. A handle the race already took is finished and must not be polled again.
    drain_readers(&mut readers).await?;
    let timed_out = matches!(stopped, Some(Stop::Timeout));
    let cancelled = matches!(stopped, Some(Stop::Cancel(_)));

    // A leader somebody else reaped is a leader that is gone. The agent is a
    // subreaper and sweeps orphaned processes, so its own sweep can be the one that
    // collects this child after a kill; reporting that as a storage error would turn
    // a finished job into a failure of the runner.
    let status = wait_status(&mut child).await?;
    // A job whose leader somebody else reaped has no status to report, so its exit
    // code and signal are absent rather than invented. The status column still says
    // what happened, because the timeout or the cancel decided it.
    #[cfg(unix)]
    let signal = status.and_then(|status| std::os::unix::process::ExitStatusExt::signal(&status));
    #[cfg(not(unix))]
    let signal = None;
    finish_run(End {
        finish: Finish {
            config,
            store,
            machine_id,
            job_id: &job_id,
        },
        argv,
        status,
        signal,
        cancelled,
        timed_out,
        streams_abandoned,
        chunks: &chunks,
        leader,
        started,
    })
    .await
}

/// Removes a rootless container that a killed job may have left behind.
async fn remove_container(config: &AgentConfig, binary: &str, job_id: &str) {
    let path = crate::container::cidfile(
        config
            .data_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new(".")),
        job_id,
    );
    crate::container::remove(binary, &path).await;
}

/// Waits for the output task, bounded by the grace a job that left a process behind gets.
async fn drain_readers(readers: &mut tokio::task::JoinHandle<Result<()>>) -> Result<()> {
    if readers.is_finished() {
        return Ok(());
    }
    match tokio::time::timeout(OUTPUT_GRACE, &mut *readers).await {
        Ok(Ok(Ok(()))) | Err(_) => Ok(()),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(error)) => Err(AerieError::Internal(format!("output task: {error}"))),
    }
}

/// Waits for the leader, treating a child its own sweep reaped as gone rather than a failure.
async fn wait_status(
    child: &mut tokio::process::Child,
) -> Result<Option<std::process::ExitStatus>> {
    match child.wait().await {
        Ok(status) => Ok(Some(status)),
        Err(error) if reaped_elsewhere(&error) => Ok(None),
        Err(error) => Err(AerieError::Storage(format!("wait: {error}"))),
    }
}

/// Applies a stop: holds an unclassified job for the owner, kills the group, and removes a
/// container that a rootless runtime may have left behind.
#[allow(clippy::too_many_arguments)]
async fn settle_stop(
    config: &AgentConfig,
    store: &aerie_store::Store,
    data_dir: &std::path::Path,
    machine_id: &str,
    job_id: &str,
    leader: Option<u32>,
    timeout: Duration,
    started: Instant,
    network_policy: aerie_policy::NetworkPolicy,
    container_binary: Option<&'static str>,
    mut stopped: Option<Stop>,
    mut streams_abandoned: bool,
    readers: &mut tokio::task::JoinHandle<Result<()>>,
    child: &mut tokio::process::Child,
    cancel_after: Option<tokio::sync::watch::Receiver<Option<Cancel>>>,
) -> Result<(Option<Stop>, bool)> {
    // A job is held once. A second unknown-failure stop after a resume is a job that failed twice,
    // and the owner has already read its state and decided to continue it: `hold` would ask the
    // same question again, so the second stop is a kill and not another hold.
    if stopped.is_none() {
        return Ok((stopped, streams_abandoned));
    }
    // The unknown-failure lane keeps the process state as evidence, so the
    // group is frozen before the kill. The other reasons kill only.
    #[cfg(unix)]
    if matches!(stopped, Some(Stop::Cancel(Cancel::Unclassified))) {
        // `cancel_after` is the receiver the first race saw the cancel on, so the second race
        // waits for the next cancel and not for the one that froze the job.
        let request = StopRequest {
            store,
            data_dir,
            machine_id,
            job_id,
            leader,
            timeout,
            started,
            allowlist: network_policy == aerie_policy::NetworkPolicy::Allowlist,
        };
        if let Some((again, again_abandoned)) =
            hold_unclassified_stop(&request, readers, child, cancel_after).await?
        {
            stopped = again;
            streams_abandoned = again_abandoned;
        }
    }
    #[cfg(not(unix))]
    let _ = cancel_after;
    // A resumed job that ended by itself has no stop here, so this is the kill for a timeout, a
    // cancel, a refused resume, or a second stop.
    if stopped.is_some() {
        let _ = kill_group(child);
    }
    // Killing the group kills the client. A rootless runtime can leave the
    // container running, so the container is removed by the identifier the
    // run wrote down.
    if let Some(binary) = container_binary {
        remove_container(config, binary, job_id).await;
    }
    Ok((stopped, streams_abandoned))
}

/// The parts of one job that the end-of-job reports share.
struct Finish<'a> {
    config: &'a AgentConfig,
    store: &'a aerie_store::Store,
    machine_id: &'a str,
    job_id: &'a str,
}

/// One finished job, as its remaining reports and its result need it.
struct End<'a> {
    finish: Finish<'a>,
    argv: &'a [String],
    status: Option<std::process::ExitStatus>,
    signal: Option<i32>,
    cancelled: bool,
    timed_out: bool,
    streams_abandoned: bool,
    chunks: &'a std::sync::atomic::AtomicU64,
    leader: Option<u32>,
    started: Instant,
}

/// Reports what a finished job left behind and returns its outcome.
async fn finish_run(end: End<'_>) -> Result<RunOutcome> {
    if end.streams_abandoned {
        report_abandoned_output(&end.finish).await;
    }
    // The leader exited, so the group can be checked for members that it left
    // behind. The leader's status stays the job's result: a successful command
    // that leaked a daemon still exited zero, so changing the status would lose
    // the real result. The audit row is the record of the leak.
    #[cfg(unix)]
    if let Some(pid) = end.leader {
        crate::daemon::release(pid);
    }
    let survivors = kill_orphans(end.leader);
    if survivors > 0 {
        report_orphans(&end.finish, survivors).await;
    }
    // A process that called `setsid` left the group that the kill above reaches.
    // The subreaper put it back in this process's hands, so it is found here, and
    // it is reported the same way a survivor is.
    //
    // The sweep is the agent's and not the job's: it takes every daemon that no live job accounts
    // for, so when two jobs end together **which** job made them is not knowable from here. The row
    // therefore says how many it took and **not** which job made them, because a row naming the job
    // that happened to finish last is a guess written into an audit chain — and it was one: the same
    // suite failed intermittently when two tests ran at once, and in production a job would have been
    // credited with a daemon another job leaked. A daemon is forbidden by the invariant whether or
    // not the job that made it has finished, which is why the kill is right and the attribution was
    // not.
    #[cfg(unix)]
    report_daemons(&end.finish).await;

    record_status(&end).await?;

    // A job that changed a protected file is the case the baseline exists for.
    // The check runs after the job, so the revert lands before the caller reads
    // the result, and one audit row per file records what was put back.
    #[cfg(unix)]
    settle_persistence(&end.finish).await;

    Ok(RunOutcome {
        exit_code: end.status.and_then(|status| status.code()),
        signal: end.signal,
        timed_out: end.timed_out,
        cancelled: end.cancelled,
        chunks: end.chunks.load(std::sync::atomic::Ordering::Relaxed),
        duration_ms: u64::try_from(end.started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// Records a job whose process left the pipes open after it exited.
async fn report_abandoned_output(finish: &Finish<'_>) {
    let job_id = finish.job_id;
    tracing::warn!(
        job_id = %job_id,
        "the job left a process holding its output, so the stream was closed"
    );
    if let Err(error) = audit(
        finish.store,
        finish.machine_id,
        "job.output_abandoned",
        &json!({"job_id": job_id, "grace_ms": OUTPUT_GRACE.as_millis()}),
    )
    .await
    {
        tracing::warn!(%error, job_id = %job_id, "audit row for job.output_abandoned failed");
    }
}

/// Records the processes a job left in its own group.
async fn report_orphans(finish: &Finish<'_>, survivors: usize) {
    let job_id = finish.job_id;
    tracing::warn!(
        job_id = %job_id,
        survivors = survivors,
        "job left processes in its group; killed them"
    );
    if let Err(error) = audit(
        finish.store,
        finish.machine_id,
        "job.orphans_killed",
        &json!({"job_id": job_id, "survivors": survivors}),
    )
    .await
    {
        tracing::warn!(%error, job_id = %job_id, "audit row for job.orphans_killed failed");
    }
}

/// Sweeps the daemons a job left outside its group and records how many.
#[cfg(unix)]
async fn report_daemons(finish: &Finish<'_>) {
    let job_id = finish.job_id;
    let daemons = crate::daemon::kill(&crate::daemon::daemons());
    if daemons.is_empty() {
        return;
    }
    tracing::warn!(
        job_id = %job_id,
        daemons = daemons.len(),
        "job left daemons outside its process group; killed them"
    );
    if let Err(error) = audit(
        finish.store,
        finish.machine_id,
        "job.daemons_killed",
        &json!({"daemons": daemons.len()}),
    )
    .await
    {
        tracing::warn!(%error, job_id = %job_id, "audit row for job.daemons_killed failed");
    }
}

/// Writes the job's final status and says what it ran with when it failed.
async fn record_status(end: &End<'_>) -> Result<()> {
    let finish = &end.finish;
    let job_id = finish.job_id;
    let status = end.status;
    let success = status.is_some_and(|status| status.success());
    let finished = finished_status(end.cancelled, end.timed_out, success);
    jobs::finish_job(
        finish.store.pool(),
        job_id,
        finished,
        status.and_then(|status| status.code()),
        end.signal,
    )
    .await?;

    // A job that ends non-zero often ends with nothing on either stream, and the
    // exit code alone does not say whether the program was missing, a library
    // was missing, or the command refused. The environment the job ran with is
    // part of that answer, and this log line is the only place it survives.
    if !success && !end.cancelled && !end.timed_out {
        tracing::warn!(
            job_id = %job_id,
            program = %end.argv.first().map_or("", String::as_str),
            exit_code = status.and_then(|status| status.code()),
            signal = end.signal,
            path = %std::env::var("PATH").unwrap_or_default(),
            output_bytes = end.chunks.load(std::sync::atomic::Ordering::Relaxed),
            "the job ended with a non-zero exit and this is what it ran with"
        );
    }

    let outcome_status = outcome_status(end.cancelled, end.timed_out, success);
    // The work is already done, so a failed audit write must not replace the
    // job's own outcome: warn and keep it. Pretending the job failed would lose
    // a result that the caller can still use.
    if let Err(error) = audit(
        finish.store,
        finish.machine_id,
        "job.finished",
        &json!({
            "job_id": job_id,
            "status": outcome_status,
            "exit_code": status.and_then(|status| status.code()),
        }),
    )
    .await
    {
        tracing::warn!(%error, job_id = %job_id, "audit row for job.finished failed");
    }
    Ok(())
}

/// The stored status of a job whose process has ended.
fn finished_status(cancelled: bool, timed_out: bool, success: bool) -> JobStatus {
    if cancelled {
        JobStatus::Cancelled
    } else if timed_out {
        JobStatus::Failed
    } else if success {
        JobStatus::Exited
    } else {
        JobStatus::Failed
    }
}

/// The name of a job's outcome for the audit row.
fn outcome_status(cancelled: bool, timed_out: bool, success: bool) -> &'static str {
    if cancelled {
        "cancelled"
    } else if timed_out {
        "timeout"
    } else if success {
        "exited"
    } else {
        "failed"
    }
}

/// Settles the persistence guard for a job that changed a protected file.
#[cfg(unix)]
async fn settle_persistence(finish: &Finish<'_>) {
    let Some(data_dir) = finish.config.data_dir.as_deref() else {
        return;
    };
    if finish.config.persist.paths.is_empty() {
        return;
    }
    match crate::persist_approval::settle(finish.config, finish.machine_id, data_dir) {
        Ok(settled) => {
            for (action, detail) in crate::persist_approval::audit_rows(&settled) {
                if let Err(error) = audit(finish.store, finish.machine_id, action, &detail).await {
                    tracing::warn!(%error, action, "the persistence audit row failed");
                }
            }
        }
        Err(error) => {
            // A baseline that cannot be checked is not a reason to lose the
            // job's result, and it is not silent either.
            tracing::error!(%error, "the persistence check failed");
        }
    }
}

/// Builds the launch vector for a job that runs in a container.
///
/// The container is the boundary, so the sandbox wrappers are not added.
fn container_launch(
    config: &AgentConfig,
    requested: Option<&str>,
    cwd: &str,
    argv: &[String],
    job_id: &str,
    network: aerie_policy::NetworkPolicy,
) -> Result<(Vec<String>, &'static str)> {
    let launch = crate::container::launch(config, requested, cwd, argv, job_id, network)?;
    let (binary, _) = crate::container::runtime(config)?;
    tracing::info!(
        job_id = %job_id,
        argv_len = argv.len(),
        "the job will run in a container"
    );
    Ok((launch, binary))
}

/// Builds the launch vector for a job that runs as a local process.
///
/// The limit script and the egress wrapper are added after the decision, so a job can never
/// hide behind `sh` or `unshare`. Landlock sits inside the namespace and `setpriv` chain, so
/// the ruleset covers the job and its children and nothing else. `setpriv` sits outside the
/// namespace wrapper, so the flag covers the whole tree. A wrapper that cannot be built
/// refuses the job, because the caller asked for a control that the agent cannot give.
fn sandbox_launch(
    config: &AgentConfig,
    egress: crate::egress::EgressMode,
    network_policy: aerie_policy::NetworkPolicy,
    allowlist: Option<&crate::nft::Allowlist>,
    argv: &[String],
) -> Result<Vec<String>> {
    let limited = with_limits(&config.sandbox, argv);
    let launch = crate::egress::wrap_policy(egress, network_policy, allowlist, &limited)?;
    let launch = if crate::sandbox::available() {
        let (read, write) = crate::sandbox::job_paths(&config.allowed_roots);
        crate::sandbox::landlock_launch(&read, &write, &launch)?
    } else {
        launch
    };
    with_no_new_privs(
        &config.sandbox,
        crate::sandbox::setpriv_available(),
        &launch,
    )
}

/// The secrets a job may inject, placed before the process exists.
#[derive(Default)]
struct PreparedSecrets {
    /// The `0600` files, which live until the job ends.
    files: SecretFiles,
    /// The descriptors the child inherits, closed once it exists.
    descriptors: SecretDescriptors,
    /// The one value that goes down standard input.
    stdin: Option<String>,
    /// The variables that tell the child where to read a value.
    env: Vec<(String, SecretSource)>,
}

/// Places every secret a job may inject, in the order the owner declared them.
///
/// A stdin value becomes a pipe, and a file value becomes a `0600` file whose path the child
/// reads from the variable the declaration names. Nothing of either reaches the argument
/// vector or the environment.
fn prepare_secrets(
    data_dir: &std::path::Path,
    secrets: &[(aerie_protocol::messages::JobSecret, String)],
) -> Result<PreparedSecrets> {
    let mut prepared = PreparedSecrets::default();
    for (declaration, value) in secrets {
        match declaration.scope.as_str() {
            "stdin" => {
                if prepared.stdin.is_some() {
                    return Err(AerieError::Invalid(
                        "a job may take one secret on standard input; a second needs a file"
                            .to_owned(),
                    ));
                }
                prepared.stdin = Some(value.clone());
            }
            "file" => {
                if !valid_env_name(&declaration.field) {
                    return Err(AerieError::Invalid(format!(
                        "the secret variable {:?} is not a name a process can read",
                        declaration.field
                    )));
                }
                let path = prepared.files.write(data_dir, value)?;
                prepared
                    .env
                    .push((declaration.field.clone(), SecretSource::Path(path)));
            }
            "fd" => {
                if !valid_env_name(&declaration.field) {
                    return Err(AerieError::Invalid(format!(
                        "the descriptor variable {:?} is not a name a process can read",
                        declaration.field
                    )));
                }
                let number = prepared.descriptors.write(value)?;
                prepared
                    .env
                    .push((declaration.field.clone(), SecretSource::Number(number)));
            }
            other => {
                return Err(AerieError::Invalid(format!(
                    "{other:?} is not a scope this machine can inject"
                )));
            }
        }
    }
    Ok(prepared)
}

/// What one stopped job needs to be frozen, held, and resumed.
struct StopRequest<'a> {
    store: &'a aerie_store::Store,
    data_dir: &'a std::path::Path,
    machine_id: &'a str,
    job_id: &'a str,
    leader: Option<u32>,
    timeout: Duration,
    started: Instant,
    allowlist: bool,
}

/// Freezes an unclassified job, holds it for the owner, and resumes it when the owner says so.
///
/// Returns the stop and the abandoned-stream flag of the second race when the job resumed, and
/// `None` when it stays stopped for the kill. The group stays stopped until the owner decides:
/// the wait has no deadline, because a hold that expired would put an unknown failure back on a
/// timer, which the lane forbids.
#[cfg(unix)]
async fn hold_unclassified_stop(
    request: &StopRequest<'_>,
    readers: &mut tokio::task::JoinHandle<Result<()>>,
    child: &mut tokio::process::Child,
    cancel_after: Option<tokio::sync::watch::Receiver<Option<Cancel>>>,
) -> Result<Option<(Option<Stop>, bool)>> {
    let frozen_at = Instant::now();
    let report = freeze_before_kill(
        request.store,
        request.machine_id,
        request.job_id,
        request.leader,
        |pgid| freeze_job_group(pgid, None, "unclassified", request.allowlist),
    )
    .await;
    let Some(summary) = report else {
        return Ok(None);
    };
    let decision = hold_frozen_job(
        request.store,
        request.data_dir,
        request.machine_id,
        request.job_id,
        &summary,
    )
    .await;
    if !matches!(decision, Some(crate::hold::Decision::Resume)) {
        return Ok(None);
    }
    // The group comes back and the readers, which never stopped, drain the rest
    // of the output. The time a job spends frozen is the owner's time and not
    // the job's, so the wall clock continues with the time that was left. The
    // egress revoke the freeze made is not undone — a job that resumes runs
    // with its network already removed, which is the conservative direction
    // and the one an operator can see.
    let held = frozen_at.elapsed();
    let remaining = request
        .timeout
        .saturating_sub(request.started.elapsed() - held);
    match resume_job_group(request.leader) {
        Ok(()) => {
            if let Err(error) = audit(
                request.store,
                request.machine_id,
                "job.resumed",
                &json!({"job_id": request.job_id}),
            )
            .await
            {
                tracing::warn!(%error, job_id = %request.job_id, "audit row for job.resumed failed");
            }
            let (again, again_abandoned, _) = race(
                readers,
                child,
                remaining,
                cancel_after,
                CancelFrom::AfterFreeze,
            )
            .await?;
            Ok(Some((again, again_abandoned)))
        }
        Err(error) => {
            // A group that cannot be continued is a group to kill, and the
            // failure is recorded rather than swallowed.
            tracing::warn!(%error, job_id = %request.job_id, "the resume failed");
            if let Err(audit_error) = audit(
                request.store,
                request.machine_id,
                "job.resume_failed",
                &json!({"job_id": request.job_id, "reason": error.to_string()}),
            )
            .await
            {
                tracing::warn!(%audit_error, job_id = %request.job_id, "audit row for job.resume_failed failed");
            }
            Ok(None)
        }
    }
}

/// Appends one audit row for a job.
///
/// The actor is always `None`: a local job has no signed-in user. The machine
/// is the enrolled machine that runs the job.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails, and
/// [`AerieError::Invalid`] when the detail cannot be written as JSON.
async fn audit(
    store: &aerie_store::Store,
    machine_id: &str,
    action: &str,
    detail: &serde_json::Value,
) -> Result<String> {
    aerie_store::append_audit(store.pool(), None, Some(machine_id), action, detail).await
}

/// Kills the processes that remain in a job's group after its leader exits.
///
/// This is a no-op on Windows: the job object owns the whole tree, so the
/// leader cannot leave a member behind. The tree kill is `taskkill /T`.
#[cfg(windows)]
fn kill_orphans(_leader: Option<u32>) -> usize {
    0
}

/// Kills the job's process tree on Windows.
#[cfg(windows)]
fn kill_group(child: &tokio::process::Child) -> std::io::Result<()> {
    let Some(pid) = child.id() else {
        return Ok(());
    };
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "taskkill exited with {status}"
        )))
    }
}

/// Why a job stopped before its streams ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stop {
    /// The wall-clock limit was reached.
    Timeout,
    /// The caller asked for a cancel, and named the reason.
    Cancel(Cancel),
}

/// Resolves with the cancel that the caller sent, or never when nobody is
/// watching.
///
/// The receiver comes back with the version it saw, so a later wait on the same receiver does not
/// see the same cancel again. [`CancelFrom::AfterFreeze`] is for a job that resumed: the cancel
/// that froze it is spent, so the wait starts at the next one.
async fn wait_for_cancel(
    mut cancel: Option<tokio::sync::watch::Receiver<Option<Cancel>>>,
    from: CancelFrom,
) -> (Cancel, Option<tokio::sync::watch::Receiver<Option<Cancel>>>) {
    let Some(receiver) = cancel.as_mut() else {
        return (std::future::pending::<Cancel>().await, None);
    };
    if from == CancelFrom::AfterFreeze && receiver.changed().await.is_err() {
        return (std::future::pending::<Cancel>().await, cancel);
    }
    loop {
        let value = *receiver.borrow_and_update();
        if let Some(value) = value {
            return (value, cancel);
        }
        if receiver.changed().await.is_err() {
            return (std::future::pending::<Cancel>().await, cancel);
        }
    }
}

/// Which cancel ends a race.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CancelFrom {
    /// The first cancel, whether it arrived before the race or not.
    Start,
    /// A cancel that arrives after this race began. The cancel that froze the job is spent and
    /// does not end the resumed job.
    AfterFreeze,
}

/// Returns true when the job's leader has exited, without reaping it.
///
/// `Child::try_wait` reaps, and a reap here is a second waiter for the leader: the `child.wait()`
/// at the end of the run then fails with `ECHILD`, which the runner reports as a job whose status
/// is unknown. Before a resume that almost never happened, because the streams closed first and the
/// select is biased toward them; after a resume the leader exits while the pipe is still open for
/// the rest of its group, so the watchdog won and the status was lost (§7.49.195). On Linux the
/// state is in `/proc`, and a zombie is a leader that has exited and will be reaped by the final
/// wait.
#[cfg(unix)]
fn leader_has_exited(_child: &mut tokio::process::Child, leader: Option<u32>) -> bool {
    let Some(pid) = leader else {
        return false;
    };
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().next())
            .is_some_and(|state| state == "Z" || state == "X"),
        // No entry: the leader is gone, and there is nothing left to wait for.
        Err(_) => true,
    }
}

/// The same question where there is no `/proc` to read.
///
/// Windows has no `ECHILD`: a `Child` that has been waited keeps its status, so the reaping
/// `try_wait` is safe there.
#[cfg(not(unix))]
fn leader_has_exited(child: &mut tokio::process::Child, _leader: Option<u32>) -> bool {
    matches!(child.try_wait(), Ok(Some(_)))
}

/// Races the output readers, the clock, and the caller's cancel.
///
/// `Ok((None, false))` is the ordinary end: the streams closed. `Ok((None, true))` is a job that
/// left a process holding its output, so the readers were abandoned after a grace and the caller
/// records it. The readers are borrowed rather than moved, so this returns without ending them: a
/// freeze stops the job's group and the owner may resume it, and the readers have to still be there
/// when it does (§7.49.195). The cancel receiver comes back, because a resumed job must not see the
/// cancel that froze it a second time.
///
/// A handle that has already been joined cannot be polled again, so a race that begins after the
/// streams ended returns at once and lets the child status decide the job.
async fn race(
    readers: &mut tokio::task::JoinHandle<Result<()>>,
    child: &mut tokio::process::Child,
    timeout: Duration,
    cancel: Option<tokio::sync::watch::Receiver<Option<Cancel>>>,
    from: CancelFrom,
) -> Result<(
    Option<Stop>,
    bool,
    Option<tokio::sync::watch::Receiver<Option<Cancel>>>,
)> {
    if readers.is_finished() {
        return Ok((None, false, None));
    }
    let mut abandoned = false;
    let leader = child.id();
    let streams = async {
        let watchdog = async {
            loop {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if leader_has_exited(child, leader) {
                    break;
                }
            }
            tokio::time::sleep(OUTPUT_GRACE).await;
        };
        tokio::select! {
            joined = &mut *readers => Some(joined),
            () = watchdog => None,
        }
    };
    // The streams are polled first, so a race that ended with the streams closed while a cancel
    // was also waiting is reported as the ordinary end.
    let (stopped, cancel) = tokio::select! {
        biased;
        result = streams => {
            match result {
                Some(joined) => {
                    joined
                        .map_err(|error| AerieError::Internal(format!("output task: {error}")))??;
                }
                None => abandoned = true,
            }
            (None, None)
        }
        () = tokio::time::sleep(timeout) => (Some(Stop::Timeout), None),
        (reason, receiver) = wait_for_cancel(cancel, from) => {
            (Some(Stop::Cancel(reason)), receiver)
        }
    };
    Ok((stopped, abandoned, cancel))
}

#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are one job's streams and where they go; a struct would add a name \
              and no clarity"
)]
async fn pump(
    store: aerie_store::Store,
    spill_root: std::path::PathBuf,
    job_id: String,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    chunks: std::sync::Arc<std::sync::atomic::AtomicU64>,
    sink: Option<EventSink>,
    secrets: Vec<String>,
) -> Result<()> {
    let mut tasks = Vec::new();
    // One redactor per stream: a value split across two reads is a fact about one stream, and a
    // shared one would hold back the tail of stdout while stderr went on.
    let values: Vec<&str> = secrets.iter().map(String::as_str).collect();
    if let Some(stdout) = stdout {
        tasks.push(tokio::spawn(read_stream(
            store.clone(),
            spill_root.clone(),
            job_id.clone(),
            Stream::Stdout,
            Box::new(stdout),
            std::sync::Arc::clone(&chunks),
            sink.clone(),
            crate::redact_value::Values::new(&values),
        )));
    }
    if let Some(stderr) = stderr {
        tasks.push(tokio::spawn(read_stream(
            store.clone(),
            spill_root,
            job_id,
            Stream::Stderr,
            Box::new(stderr),
            std::sync::Arc::clone(&chunks),
            sink.clone(),
            crate::redact_value::Values::new(&values),
        )));
    }
    for task in tasks {
        task.await
            .map_err(|e| AerieError::Internal(format!("output task: {e}")))??;
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are one stream and where it goes, plus the redactor it owns"
)]
async fn read_stream(
    store: aerie_store::Store,
    spill_root: std::path::PathBuf,
    job_id: String,
    stream: Stream,
    mut reader: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    chunks: std::sync::Arc<std::sync::atomic::AtomicU64>,
    sink: Option<EventSink>,
    mut redactor: crate::redact_value::Values,
) -> Result<()> {
    let mut buffer = vec![0u8; 32 * 1024];
    // The sequence number is per stream. A single counter across both streams
    // would break the rule that the store enforces: a stream must arrive in
    // order, and two interleaved streams cannot promise that on one counter.
    let mut seq = 0i64;
    loop {
        let read = reader
            .read(&mut buffer)
            .await
            .map_err(|e| AerieError::Storage(format!("read output: {e}")))?;
        if read == 0 {
            break;
        }
        // The value is removed before anything else sees the bytes: before the store, so a job's
        // output rows cannot hold it, and before the event, so a hub cannot.
        let safe = redactor.push(&buffer[..read]);
        let redacted = redactor.redacted();
        if !safe.is_empty() {
            append_stream(
                &store,
                &spill_root,
                &job_id,
                seq,
                stream,
                &safe,
                redacted,
                &chunks,
                &sink,
            )
            .await?;
            seq += 1;
        }
    }
    // Nothing more can arrive, so the bytes held back because a value could begin in them are
    // released — redacted, and with the same rule as every other chunk.
    let tail = redactor.finish();
    if !tail.is_empty() {
        append_stream(
            &store,
            &spill_root,
            &job_id,
            seq,
            stream,
            &tail,
            redactor.redacted(),
            &chunks,
            &sink,
        )
        .await?;
    }
    Ok(())
}

/// Stores one chunk and sends it, reporting whether a value was removed.
#[allow(
    clippy::too_many_arguments,
    reason = "the arguments are one chunk and its place, and naming them in a struct would only \
              move the same list"
)]
async fn append_stream(
    store: &aerie_store::Store,
    spill_root: &std::path::Path,
    job_id: &str,
    seq: i64,
    stream: Stream,
    data: &[u8],
    redacted: bool,
    chunks: &std::sync::atomic::AtomicU64,
    sink: &Option<EventSink>,
) -> Result<()> {
    jobs::append_output(store.pool(), spill_root, job_id, seq, stream, data).await?;
    // The chunk counter is per job and only feeds the outcome. The sequence number in the event
    // is per stream.
    let _ = chunks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(sink) = sink {
        let _ = sink.send(RunnerEvent::Chunk {
            seq: u64::try_from(seq).unwrap_or(0),
            stream,
            data: data.to_vec(),
            redacted,
        });
    }
    Ok(())
}

/// How long the output streams get to close after the job's leader exits.
///
/// A job's own pipes close at once, so the grace is only spent when something
/// else holds them — a daemon the job left behind. Two seconds is long enough
/// for a legitimate writer to flush and short enough that a job does not appear
/// to hang.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// Kills the job's process tree.
///
/// The two platforms name the tree differently and have no common call. Unix
/// signals the process group. Windows asks `taskkill` for the tree, because the
/// group flag alone does not reach a grandchild.
#[cfg(unix)]
fn kill_group(child: &tokio::process::Child) -> std::io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process_group};
    let Some(pid) = child.id() else {
        return Ok(());
    };
    let Some(pid) = Pid::from_raw(i32::try_from(pid).unwrap_or_default()) else {
        return Ok(());
    };
    kill_process_group(pid, Signal::KILL).map_err(std::io::Error::from)
}

/// Kills the processes that remain in a job's group after its leader exits.
///
/// Returns the number of survivors that were found and killed. The group
/// identifier equals the leader identifier, because the runner starts the job
/// with `process_group(0)`.
///
/// The check reads `/proc`, so it is available on Linux. Another Unix system has
/// no `/proc`, and this call reports no survivors there. A zombie is not a
/// survivor: it holds no work, and the reaper of its parent removes it.
#[cfg(unix)]
fn kill_orphans(leader: Option<u32>) -> usize {
    let survivors = group_members(leader);
    if survivors.is_empty() {
        return 0;
    }
    // The group identifier stays valid while a member holds it, so one kill
    // reaches every member, including a member that started after the scan.
    let pid = leader.and_then(|pid| i32::try_from(pid).ok());
    if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw)
        && let Err(error) = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL)
    {
        tracing::warn!(%error, "kill of the remaining process group failed");
    }
    survivors.len()
}

/// Returns the identifiers of the live processes in a job's group.
///
/// The state and the group identifier are the third and the fifth field of
/// `/proc/<pid>/stat`. The second field is the command name in parentheses, so
/// the parse starts after the last `)`.
#[cfg(unix)]
fn group_members(leader: Option<u32>) -> Vec<u32> {
    let Some(group) = leader.and_then(|pid| i32::try_from(pid).ok()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut members = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, fields)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        let _parent = fields.next();
        let member_group = fields.next().and_then(|field| field.parse::<i32>().ok());
        if member_group == Some(group) && state != Some("Z") {
            members.push(pid);
        }
    }
    members
}

/// Freezes a job group for the unknown-failure lane, before a kill.
///
/// The lane calls this when the reason is an unknown failure, because the
/// process state is evidence and a kill destroys it. An owner cancel does not
/// call it: that path kills the group, and a kill is the design there.
///
/// `allowlist` is true when the job installed an egress allowlist. Only then does a table exist
/// to revoke; a job with no allowlist has nothing to remove, and the revoke must not fail for it.
///
/// The freeze order and the report are proven by the tests in
/// [`crate::freeze`].
#[cfg(unix)]
pub(crate) fn freeze_job_group(
    pgid: u32,
    cgroup: Option<&std::path::Path>,
    reason: &str,
    allowlist: bool,
) -> Result<crate::freeze::Report> {
    let freeze = crate::freeze::Freeze::new(pgid, cgroup, reason);
    if allowlist {
        freeze.freeze(&mut crate::freeze::NftRevoke::for_group(pgid))
    } else {
        freeze.freeze(&mut crate::freeze::NoEgress)
    }
}

/// Brings a frozen job group back, so the work continues.
///
/// The owner decided this: the freeze kept the process state and the resume is the answer to what
/// the state showed. A failure names itself and the caller kills the group instead.
#[cfg(unix)]
pub(crate) fn resume_job_group(pgid: Option<u32>) -> Result<()> {
    let Some(pgid) = pgid else {
        return Err(AerieError::Invalid(
            "the frozen job has no process group to resume".to_owned(),
        ));
    };
    crate::freeze::Freeze::new(pgid, None, "resume").resume()
}

/// Freezes the group of an unclassified stop and records the report.
///
/// The audit row is written for a partial report as well, so a freeze that did
/// not complete is visible. A failed freeze writes a row with the error, so no
/// report is dropped silently. The job still ends `cancelled`: the freeze
/// keeps evidence, and it does not decide the job result.
#[cfg(unix)]
async fn freeze_before_kill(
    store: &aerie_store::Store,
    machine_id: &str,
    job_id: &str,
    leader: Option<u32>,
    freeze: impl FnOnce(u32) -> Result<crate::freeze::Report>,
) -> Option<String> {
    let Some(pgid) = leader else {
        tracing::warn!(job_id = %job_id, "the frozen job has no process group");
        return None;
    };
    match freeze(pgid) {
        Ok(report) => {
            if let Err(error) = audit(
                store,
                machine_id,
                "job.frozen",
                &json!({
                    "job_id": job_id,
                    "frozen": report.frozen,
                    "live_processes": report.live_processes,
                    "running_processes": report.running_processes,
                    "listening_sockets": report.listening_sockets,
                    "summary": report.summary(),
                }),
            )
            .await
            {
                tracing::warn!(%error, job_id = %job_id, "audit row for job.frozen failed");
            }
            Some(report.summary())
        }
        Err(error) => {
            tracing::warn!(%error, job_id = %job_id, "the freeze failed");
            if let Err(audit_error) = audit(
                store,
                machine_id,
                "job.frozen",
                &json!({
                    "job_id": job_id,
                    "frozen": false,
                    "live_processes": 0,
                    "running_processes": 0,
                    "listening_sockets": 0,
                    "error": error.to_string(),
                }),
            )
            .await
            {
                tracing::warn!(%audit_error, job_id = %job_id, "audit row for job.frozen failed");
            }
            None
        }
    }
}

/// Records a frozen job and waits for the owner's decision about it.
///
/// The hold is a file, so it survives a restart of the agent and works when the
/// store will not open. The decision is a file too: [`crate::hold::Decision::Kill`] releases the
/// job to the kill, and [`crate::hold::Decision::Resume`] continues it. The readers outlive the
/// freeze, so a resumed process has somewhere to write. The wait has no deadline, and the decision
/// ends it. A hold that could not be recorded returns `None`, and the caller kills.
#[cfg(unix)]
async fn hold_frozen_job(
    store: &aerie_store::Store,
    data_dir: &std::path::Path,
    machine_id: &str,
    job_id: &str,
    summary: &str,
) -> Option<crate::hold::Decision> {
    if let Err(error) = crate::hold::set(data_dir, job_id, summary) {
        tracing::warn!(%error, job_id = %job_id, "the job could not be held");
        return None;
    }
    if let Err(error) = audit(
        store,
        machine_id,
        "job.held",
        &json!({"job_id": job_id, "summary": summary}),
    )
    .await
    {
        tracing::warn!(%error, job_id = %job_id, "audit row for job.held failed");
    }
    let decision = crate::hold::wait_for_decision(data_dir, job_id).await;
    let action = match decision {
        crate::hold::Decision::Kill => "job.released",
        crate::hold::Decision::Resume => "job.resume_decided",
    };
    if let Err(error) = audit(store, machine_id, action, &json!({"job_id": job_id})).await {
        tracing::warn!(%error, job_id = %job_id, "audit row for {action} failed");
    }
    if let Err(error) = crate::hold::clear(data_dir, job_id) {
        tracing::warn!(%error, job_id = %job_id, "the hold files could not be cleared");
    }
    Some(decision)
}

#[test]
fn a_child_collected_elsewhere_is_not_a_runner_failure() {
    // ECHILD is 10. The agent is a subreaper, so its own sweep can collect a job's
    // leader after a kill; that is a job that is gone and not a runner that broke.
    assert!(reaped_elsewhere(&std::io::Error::from_raw_os_error(10)));
    assert!(!reaped_elsewhere(&std::io::Error::from_raw_os_error(2)));
    assert!(!reaped_elsewhere(&std::io::Error::other("something else")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_policy::CapabilitySet;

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
        set.insert(aerie_policy::Capability::ProcExecWrite);
        set
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    /// A job that calls `setsid` leaves the group the runner kills.
    ///
    /// This is the gap the subreaper closes: the group scan cannot see the
    /// process, and the scan of this process's children can, because the kernel
    /// hands an orphaned descendant to a subreaper instead of to init. Only the
    /// identifier the shell reports is killed, because the test binary runs its
    /// tests in parallel and its other children belong to other tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_setsid_child_escapes_the_group_and_the_subreaper_finds_it() {
        if !crate::daemon::become_subreaper() {
            eprintln!("this host refuses to make a process a subreaper; skipped");
            return;
        }
        let dir = tempfile::tempdir().expect("no temporary directory");
        let pid_file = dir.path().join("daemon.pid");
        // `setsid` forks when it is not a group leader, so the identifier of the
        // process it was given is not the daemon's. The daemon writes its own
        // identifier instead, and its output is discarded so that nothing holds
        // the pipe the shell was read through.
        let script = format!(
            "setsid sh -c 'echo $$ > {}; exec sleep 60' >/dev/null 2>&1 &",
            pid_file.display()
        );
        let mut shell = std::process::Command::new("sh")
            .args(["-c", &script])
            .spawn()
            .expect("the shell did not start");
        let leader = shell.id();
        shell.wait().expect("the shell did not exit");

        let daemon = wait_for_pid(&pid_file);
        assert!(
            group_members(Some(leader)).is_empty(),
            "the daemon stayed in the job's process group"
        );
        assert!(
            kill_orphans(Some(leader)) == 0,
            "the group scan found a survivor"
        );
        assert!(
            crate::daemon::daemons().contains(&daemon),
            "the subreaper did not report the daemon"
        );

        assert_eq!(crate::daemon::kill(&[daemon]), vec![daemon]);
        assert!(
            !crate::daemon::daemons().contains(&daemon),
            "the daemon survived the kill"
        );
    }

    /// A declaration of one secret, for the injection tests.
    #[cfg(unix)]
    fn declared(scope: &str, field: &str) -> aerie_protocol::messages::JobSecret {
        aerie_protocol::messages::JobSecret {
            reference: "secret://vault/db#password".to_owned(),
            scope: scope.to_owned(),
            field: field.to_owned(),
            purpose: "the test needs it".to_owned(),
        }
    }

    /// Collects the chunks a run sent to its sink, joined as one string.
    /// Collects the output a job's sink received.
    ///
    /// The chunks are forwarded by the reader task, which can still be finishing when the job's
    /// process exits, so a `try_recv` loop reads whatever happens to be queued — which under load
    /// can be nothing, and the failure then looks like a job that printed nothing. This waits for
    /// the channel to go quiet instead, with a deadline so a worker that leaked its sender cannot
    /// hang a test.
    async fn collected(received: &mut tokio::sync::mpsc::UnboundedReceiver<RunnerEvent>) -> String {
        // The caller drops its sender before it reads, and `run` joins both output tasks before it
        // returns, so every chunk that will ever arrive is already in the channel: the end of the
        // channel is the end of the output. A quiet window is a guess, and under a loaded suite a
        // two-command pipeline can be silent for longer than any window short enough to keep the
        // tests quick (§7.49.181).
        let mut text = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match tokio::time::timeout_at(deadline, received.recv()).await {
                Ok(Some(RunnerEvent::Chunk { data, .. })) => {
                    text.push_str(&String::from_utf8_lossy(&data));
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => panic!("the sink was not closed within thirty seconds"),
            }
        }
        text
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stdin_secret_reaches_the_child_and_no_other_place() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let secrets = vec![(declared("stdin", ""), "hunter2".to_owned())];
        // The child digests what it read instead of printing it, because the value is now
        // removed from the output: a test that printed it could not tell delivery from
        // redaction.
        let script = "sha256sum | cut -d' ' -f1";
        let argv = vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
        let grant = signed_grant("a-1", &machine, &argv, aerie_core::now_unix() + 600);
        let (sink, mut received) = tokio::sync::mpsc::unbounded_channel();
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: Some(&dir.path().to_string_lossy()),
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv,
                // A minute and not ten seconds: the writer is a task on the same runtime as
                // the gate's other work, and a loaded machine made a ten-second limit into a
                // killed child rather than a failing claim.
                timeout: Duration::from_secs(60),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                sink: Some(&sink),
                container: None,
                cancel: None,
                secrets: &secrets,
            },
        )
        .await
        .unwrap();
        // The run has returned, so every chunk has been sent. Dropping the sender closes the channel
        // and `collected` reads to its end rather than guessing at a quiet window.
        drop(sink);
        // The digest proves the child read the value: the same bytes hash the same way.
        let text = collected(&mut received).await;
        assert_eq!(
            text.trim_end(),
            aerie_core::hash::sha256_hex(b"hunter2\n"),
            "exit {:?} signal {:?}",
            outcome.exit_code,
            outcome.signal
        );
        assert!(
            !text.contains("hunter2"),
            "the value must not reach the output: {text}"
        );
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_secret_is_private_and_removed_when_the_job_ends() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let secrets = vec![(declared("file", "DB_PASSWORD_FILE"), "hunter3".to_owned())];
        // Mode and digest: the mode because the file must be private, and the digest because
        // the content is removed from the output before it reaches the test.
        let script =
            r#"stat -c %a "$DB_PASSWORD_FILE"; sha256sum "$DB_PASSWORD_FILE" | cut -d' ' -f1"#;
        let argv = vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
        let grant = signed_grant("a-2", &machine, &argv, aerie_core::now_unix() + 600);
        let (sink, mut received) = tokio::sync::mpsc::unbounded_channel();
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: Some(&dir.path().to_string_lossy()),
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv,
                timeout: Duration::from_secs(60),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                sink: Some(&sink),
                container: None,
                cancel: None,
                secrets: &secrets,
            },
        )
        .await
        .unwrap();
        // As above: the run has returned, so the channel is closed here and read to its end.
        drop(sink);
        let text = collected(&mut received).await;
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("600"),
            "the file must be readable by its owner only"
        );
        assert_eq!(
            lines.next(),
            Some(aerie_core::hash::sha256_hex(b"hunter3").as_str()),
            "exit {:?} signal {:?}",
            outcome.exit_code,
            outcome.signal
        );
        assert!(
            !text.contains("hunter3"),
            "the value must not reach the output: {text}"
        );
        // The file is gone once the job is over: nothing of the value is left on disk.
        let base = dir.path().join("secret-files");
        let left: Vec<_> = std::fs::read_dir(&base)
            .map(|entries| entries.filter_map(|entry| entry.ok()).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(left.is_empty(), "a secret file was left behind: {left:?}");
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_descriptor_secret_reaches_the_child_and_no_other_place() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let secrets = vec![(declared("fd", "AERIE_SECRET_FD"), "hunter4".to_owned())];
        // The child reports the digest of what the descriptor held and the shape of the variable:
        // the value itself is removed from the output, so the digest is what proves delivery.
        let script = r#"printf 'var=%s ' "$AERIE_SECRET_FD"; printf 'digest=%s' "$(sha256sum <&$AERIE_SECRET_FD | cut -d' ' -f1)"; printf ' stdin=%s' "$(wc -c)""#;
        let argv = vec!["/bin/bash".to_owned(), "-c".to_owned(), script.to_owned()];
        let grant = signed_grant("a-4", &machine, &argv, aerie_core::now_unix() + 600);
        let (sink, mut received) = tokio::sync::mpsc::unbounded_channel();
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: Some(&dir.path().to_string_lossy()),
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv,
                timeout: Duration::from_secs(60),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                sink: Some(&sink),
                container: None,
                cancel: None,
                secrets: &secrets,
            },
        )
        .await
        .unwrap();
        // As above: the run has returned, so the channel is closed here and read to its end.
        drop(sink);
        let text = collected(&mut received).await;
        // The value arrives on the inherited descriptor, which is plan 7.21's first preference,
        // and it is the only place it arrives.
        // The value arrives on the inherited descriptor, which is plan 7.21's first preference:
        // the digest of what the child read is the digest of the value.
        assert!(
            text.contains(&format!(
                "digest={}",
                aerie_core::hash::sha256_hex(b"hunter4")
            )),
            "the descriptor must carry the value: {text}"
        );
        assert!(
            text.contains("stdin=0"),
            "an fd secret must not also arrive on standard input: {text}"
        );
        // The variable carries a number, not a value.
        assert!(
            text.contains("var=") && !text.contains("var=hunter4"),
            "the variable must hold a number: {text}"
        );
        assert!(
            !text.contains("hunter4"),
            "the value must not reach the output: {text}"
        );
        assert_eq!(outcome.signal, None);
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn two_descriptor_secrets_arrive_on_two_descriptors() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let secrets = vec![
            (declared("fd", "FIRST_FD"), "one".to_owned()),
            (declared("fd", "SECOND_FD"), "two".to_owned()),
        ];
        let script = r#"printf '%s-%s' "$(sha256sum <&$FIRST_FD | cut -d' ' -f1)" "$(sha256sum <&$SECOND_FD | cut -d' ' -f1)""#;
        let argv = vec!["/bin/bash".to_owned(), "-c".to_owned(), script.to_owned()];
        let grant = signed_grant("a-5", &machine, &argv, aerie_core::now_unix() + 600);
        let (sink, mut received) = tokio::sync::mpsc::unbounded_channel();
        run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: Some(&dir.path().to_string_lossy()),
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv,
                timeout: Duration::from_secs(60),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                sink: Some(&sink),
                container: None,
                cancel: None,
                secrets: &secrets,
            },
        )
        .await
        .unwrap();
        // As above: the run has returned, so the channel is closed here and read to its end.
        drop(sink);
        let text = collected(&mut received).await;
        assert_eq!(
            text,
            format!(
                "{}-{}",
                aerie_core::hash::sha256_hex(b"one"),
                aerie_core::hash::sha256_hex(b"two")
            ),
            "each declaration gets its own descriptor"
        );
        assert!(!text.contains("one-two"), "{text}");
        store.close().await;
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_variable_must_be_a_name() {
        let mut descriptors = SecretDescriptors::default();
        assert!(descriptors.write("value").unwrap() >= 3);
        assert_eq!(
            descriptors.readers.len(),
            1,
            "the read end is kept until the spawn"
        );
        // A value too large for a pipe is refused with a sentence that names the alternative.
        let huge = "x".repeat(SecretDescriptors::MAX + 1);
        let error = descriptors.write(&huge).unwrap_err();
        assert!(error.to_string().contains("file scope"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_second_stdin_secret_is_refused() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let secrets = vec![
            (declared("stdin", ""), "one".to_owned()),
            (declared("stdin", ""), "two".to_owned()),
        ];
        let argv = vec!["/bin/true".to_owned()];
        let grant = signed_grant("a-3", &machine, &argv, aerie_core::now_unix() + 600);
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: Some(&dir.path().to_string_lossy()),
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv,
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                sink: None,
                container: None,
                cancel: None,
                secrets: &secrets,
            },
        )
        .await
        .unwrap_err();
        assert!(
            outcome.to_string().contains("one secret on standard input"),
            "{outcome}"
        );
        store.close().await;
    }

    /// A job that daemonises leaves a process the group kill cannot reach.
    ///
    /// This is the whole path: the runner starts a job, the job calls `setsid`,
    /// the job ends, and the survivor is killed and recorded. The daemon is
    /// found afterwards by its command line rather than by a file it writes,
    /// because a process that is killed may never get to write one — the marker
    /// is a unique path in its argument vector, and a scan of `/proc` can tell
    /// whether anything still runs it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_daemon_a_job_left_is_killed_and_recorded() {
        if !crate::daemon::become_subreaper() {
            eprintln!("this host refuses to make a process a subreaper; skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = aerie_store::Store::open_memory().await.unwrap();
        let machine = "machine-1";
        let config = grant_config(dir.path());
        // The marker is a sleep duration, because the job's writable roots are
        // this machine's configuration and a file is not something the test can
        // count on. A duration that no other process would choose is enough to
        // find the daemon afterwards.
        let marker = "271.5";
        assert!(
            !running_with_marker(marker),
            "the marker was already running before the job"
        );
        let script = format!("setsid sleep {marker} >/dev/null 2>&1 & exit 0");
        let command = argv(&[
            "find",
            ".",
            "-maxdepth",
            "0",
            "-exec",
            "sh",
            "-c",
            &script,
            ";",
        ]);
        let grant = signed_grant("a-6", machine, &command, aerie_core::now_unix() + 300);
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &command,
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit_code, Some(0));

        // The daemon is gone, and that is the claim that matters. Which job's
        // row names it is not asserted here: a sweep belongs to whichever job
        // ends last, and this binary runs its tests in parallel, so a concurrent
        // job may have swept this one first. In production the same is true, and
        // it is why the count is in the detail of the row that swept.
        let mut gone = false;
        for _ in 0..250 {
            if !running_with_marker(marker) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "the daemon outlived its job");
        store.close().await;
    }

    /// Reports whether any process runs with the marker in its argument vector.
    #[cfg(target_os = "linux")]
    fn running_with_marker(needle: &str) -> bool {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let numeric = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.parse::<u32>().is_ok());
            if !numeric {
                continue;
            }
            let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let text = String::from_utf8_lossy(&cmdline);
            if text.contains(needle) {
                return true;
            }
        }
        false
    }

    /// Reads the identifier a background process wrote, waiting a moment for it.
    #[cfg(target_os = "linux")]
    fn wait_for_pid(path: &std::path::Path) -> u32 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return pid;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the daemon wrote no identifier to {}", path.display());
    }

    /// Checks one vector with no grant, against the fixture machine.
    fn check(
        argv: &[String],
        grant: Option<&aerie_policy::grant::ApprovalGrant>,
    ) -> (Decision, RiskClass) {
        authorise(
            &AgentConfig::default(),
            "machine-1",
            &bundle(),
            &caps(),
            argv,
            grant,
        )
        .unwrap()
    }

    const GRANT_SEED: [u8; 32] = [9u8; 32];

    /// The hub key that the fixture signs with. The agent never has this.
    fn grant_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&GRANT_SEED)
    }

    fn pinned_public() -> String {
        aerie_core::hash::hex_encode(grant_key().verifying_key().as_bytes())
    }

    fn pinned_id() -> String {
        aerie_store::hub_keys::identifier(&pinned_public())
    }

    /// Pins the public key and returns a config that points at the directory.
    fn grant_config(dir: &std::path::Path) -> AgentConfig {
        crate::pinned::save(
            dir,
            &crate::pinned::PinnedKey {
                key_id: pinned_id(),
                public_key: pinned_public(),
            },
        )
        .unwrap();
        AgentConfig {
            data_dir: Some(dir.to_path_buf()),
            ..AgentConfig::default()
        }
    }

    /// Builds one signed grant for an exact command line on one machine.
    fn signed_grant(
        id: &str,
        machine: &str,
        argv: &[String],
        expiry: i64,
    ) -> aerie_policy::grant::ApprovalGrant {
        let body = aerie_policy::grant::GrantBody {
            approval_id: id.to_owned(),
            machine_id: machine.to_owned(),
            action_hash: aerie_policy::grant::action_hash(argv),
            approver_user_id: aerie_core::UserId::new(),
            nonce: aerie_core::Nonce::new(),
            expires_at: expiry,
            single_use: true,
        };
        aerie_policy::grant::ApprovalGrant::sign(&grant_key(), &pinned_id(), body).unwrap()
    }

    #[test]
    fn a_read_is_authorised() {
        let (decision, risk) = check(&argv(&["ls"]), None);
        assert!(decision.is_allowed());
        assert_eq!(risk, RiskClass::R0);
    }

    #[test]
    fn a_destructive_action_is_refused_even_in_allow_all() {
        // A delete outside the allowed roots is R2, so it needs a grant.
        let (decision, risk) = check(&argv(&["rm", "-rf", "/var/tmp/x"]), None);
        assert!(!decision.is_allowed());
        assert_eq!(risk, RiskClass::R2);
        assert!(decision.reason().contains("per-action approval"));
        assert!(decision.reason().contains("carries none"));
    }

    #[test]
    fn a_critical_action_is_refused() {
        let (decision, risk) = check(&argv(&["sudo", "ls"]), None);
        assert!(!decision.is_allowed());
        assert_eq!(risk, RiskClass::R3);
        assert!(decision.reason().contains("per-action approval"));
    }

    #[test]
    fn a_hard_deny_is_refused_with_the_reason() {
        let (decision, _) = check(&argv(&["rm", "-rf", "/"]), None);
        assert!(!decision.is_allowed());
        assert!(decision.reason().contains("hard deny"));
    }

    #[test]
    fn a_missing_capability_is_refused() {
        let read_only = CapabilitySet::baseline();
        let (decision, _) = authorise(
            &AgentConfig::default(),
            "machine-1",
            &bundle(),
            &read_only,
            &argv(&["touch", "/tmp/x"]),
            None,
        )
        .unwrap();
        assert!(!decision.is_allowed());
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn a_destructive_action_with_a_valid_grant_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let config = grant_config(dir.path());
        let command = argv(&["rm", "-rf", "/var/tmp/x"]);
        let grant = signed_grant(
            "grant-1",
            "machine-1",
            &command,
            aerie_core::now_unix() + 300,
        );
        let (decision, risk) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(decision.is_allowed(), "{}", decision.reason());
        assert_eq!(risk, RiskClass::R2);
    }

    #[test]
    fn a_grant_does_not_grant_a_missing_capability() {
        // A credential read is R3, so it needs a grant, and the derived
        // `creds.read` is a separate question that no grant answers. A machine
        // with process execution and an approval still may not read a key file.
        let command = argv(&["cat", "/etc/shadow"]);
        let grant = signed_grant(
            "grant-shadow",
            "machine-1",
            &command,
            aerie_core::now_unix() + 300,
        );
        let (decision, risk) = check(&command, Some(&grant));
        assert_eq!(risk, RiskClass::R3);
        assert!(
            !decision.is_allowed(),
            "a grant overrode the missing creds.read capability"
        );
        assert!(
            decision.reason().contains("creds.read"),
            "the refusal does not name the missing capability: {}",
            decision.reason()
        );
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn a_grant_and_the_capability_together_allow_a_credential_read() {
        let command = argv(&["cat", "/etc/shadow"]);
        let grant = signed_grant(
            "grant-shadow-2",
            "machine-1",
            &command,
            aerie_core::now_unix() + 300,
        );
        let mut capabilities = caps();
        capabilities.insert(aerie_policy::Capability::CredsRead);
        let (decision, risk) = authorise(
            &grant_config(tempfile::tempdir().unwrap().path()),
            "machine-1",
            &bundle(),
            &capabilities,
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(decision.is_allowed(), "{}", decision.reason());
        assert_eq!(risk, RiskClass::R3);
    }

    #[test]
    fn a_destructive_action_without_a_grant_names_the_approval() {
        let (decision, risk) = check(&argv(&["rm", "-rf", "/var/tmp/x"]), None);
        assert!(!decision.is_allowed());
        assert_eq!(risk, RiskClass::R2);
        assert!(decision.reason().contains("aerie-hub approve"));
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn a_grant_for_another_machine_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = grant_config(dir.path());
        let command = argv(&["rm", "-rf", "/var/tmp/x"]);
        let grant = signed_grant(
            "grant-1",
            "machine-2",
            &command,
            aerie_core::now_unix() + 300,
        );
        let (decision, _) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(!decision.is_allowed());
        assert!(
            decision.reason().contains("another machine"),
            "{}",
            decision.reason()
        );
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn a_grant_for_another_command_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = grant_config(dir.path());
        let command = argv(&["rm", "-rf", "/var/tmp/x"]);
        let other = argv(&["rm", "-rf", "/var/tmp/y"]);
        let grant = signed_grant("grant-1", "machine-1", &other, aerie_core::now_unix() + 300);
        let (decision, _) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(!decision.is_allowed());
        assert!(
            decision.reason().contains("another command"),
            "{}",
            decision.reason()
        );
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn an_expired_grant_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = grant_config(dir.path());
        let command = argv(&["rm", "-rf", "/var/tmp/x"]);
        let grant = signed_grant("grant-1", "machine-1", &command, aerie_core::now_unix() - 1);
        let (decision, _) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(!decision.is_allowed());
        assert!(
            decision.reason().contains("expired"),
            "{}",
            decision.reason()
        );
    }

    // Verifying a grant is Unix-only in this build, so a grant that must
    // be accepted cannot be produced here.
    #[cfg(unix)]
    #[test]
    fn a_replayed_grant_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let config = grant_config(dir.path());
        let command = argv(&["rm", "-rf", "/var/tmp/x"]);
        let grant = signed_grant(
            "grant-1",
            "machine-1",
            &command,
            aerie_core::now_unix() + 300,
        );
        let (first, _) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(first.is_allowed(), "{}", first.reason());
        let (second, _) = authorise(
            &config,
            "machine-1",
            &bundle(),
            &caps(),
            &command,
            Some(&grant),
        )
        .unwrap();
        assert!(!second.is_allowed());
        assert!(
            second.reason().contains("already used"),
            "{}",
            second.reason()
        );
    }

    #[test]
    fn the_wrapper_adds_setpriv_when_the_sandbox_asks() {
        let original = argv(&["ls", "-l"]);
        let wrapped =
            with_no_new_privs(&crate::sandbox::Rules::default(), true, &original).unwrap();
        assert_eq!(wrapped[0], "setpriv");
        assert_eq!(wrapped[1], "--no-new-privs");
        assert_eq!(wrapped[2], "--");
        assert_eq!(&wrapped[3..], &original[..]);
    }

    #[test]
    fn setpriv_sits_outside_the_namespace_wrapper() {
        let original = argv(&["unshare", "--net", "--", "ls"]);
        let wrapped =
            with_no_new_privs(&crate::sandbox::Rules::default(), true, &original).unwrap();
        assert_eq!(wrapped[0], "setpriv");
        assert_eq!(wrapped[3], "unshare");
        assert_eq!(&wrapped[4..], &original[1..]);
    }

    // `limit_shell` is the Linux rlimit script; the launch shape is Linux's.
    #[cfg(unix)]
    #[test]
    fn landlock_sits_inside_the_namespace_and_setpriv() {
        if !crate::sandbox::available() {
            eprintln!("skipped: this kernel does not support Landlock");
            return;
        }
        let original = argv(&["cat", "note.txt"]);
        let limited = with_limits(&crate::sandbox::Rules::default(), &original);
        let (read, write) = crate::sandbox::job_paths(&["/srv/project".to_owned()]);
        let launch = crate::sandbox::landlock_launch(&read, &write, &limited).unwrap();
        let launch = with_no_new_privs(&crate::sandbox::Rules::default(), true, &launch).unwrap();
        // `setpriv` is first, the sandbox is next, and the limit script is last,
        // so the ruleset covers the script and the job.
        assert_eq!(launch[0], "setpriv");
        assert_eq!(launch[2], "--");
        assert!(
            launch[3].contains("aerie-agent"),
            "the agent binary is next: {}",
            launch[3]
        );
        let sandbox = launch
            .iter()
            .position(|part| part == "sandbox-exec")
            .unwrap();
        assert_eq!(sandbox, 4, "the sandbox is inside setpriv");
        let separator = launch[sandbox..]
            .iter()
            .position(|part| part == "--")
            .map(|index| index + sandbox)
            .unwrap();
        assert_eq!(launch[separator + 1], limit_shell());
        assert_eq!(&launch[separator + 5..], original.as_slice());
    }

    #[test]
    fn a_missing_setpriv_refuses_the_job() {
        let error = with_no_new_privs(&crate::sandbox::Rules::default(), false, &argv(&["ls"]))
            .unwrap_err();
        assert_eq!(error.code(), "config");
        assert!(error.message().contains("setpriv"), "{}", error.message());
    }

    async fn fixture() -> (aerie_store::Store, tempfile::TempDir, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        sqlx_fixture(&store, dir.path()).await;
        (store, dir, "machine-1".to_owned())
    }

    async fn sqlx_fixture(store: &aerie_store::Store, _dir: &std::path::Path) {
        aerie_store::test_support::insert_machine(store.pool(), "machine-1").await;
    }

    async fn newest_job(store: &aerie_store::Store) -> String {
        aerie_store::test_support::newest_job_id(store.pool())
            .await
            .unwrap_or_default()
    }

    async fn job_count(store: &aerie_store::Store) -> i64 {
        aerie_store::test_support::job_count(store.pool()).await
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

    #[tokio::test]
    async fn a_shell_string_is_refused() {
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        // A shell with inline code is R3. Nothing runs, so no row is written.
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["sh", "-c", "echo hello"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await;
        assert!(outcome.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_only_job_runs_and_records_output() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello from aerie\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["cat", &path]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(!outcome.timed_out);

        let job = newest_job(&store).await;
        let tail = jobs::read_tail(store.pool(), &job, Stream::Stdout, 64)
            .await
            .unwrap();
        assert!(tail.contains("hello from aerie"), "tail was {tail:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_cannot_read_outside_its_allowed_roots() {
        if !crate::sandbox::available() || !crate::sandbox::setpriv_available() {
            eprintln!("skipped: this host cannot apply Landlock or run setpriv");
            return;
        }
        // A world-readable file outside every root shows the rule on a normal
        // user; root reads `/etc/shadow` instead.
        let target = ["/etc/shadow", "/etc/hostname"]
            .into_iter()
            .find(|path| {
                std::process::Command::new("cat")
                    .arg(path)
                    .output()
                    .is_ok_and(|output| output.status.success())
            })
            .expect("a file outside the roots that is readable without the sandbox");
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["cat", target]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert_ne!(outcome.exit_code, Some(0), "the job read {target}");
        let job = newest_job(&store).await;
        let tail = jobs::read_tail(store.pool(), &job, Stream::Stderr, 64)
            .await
            .unwrap();
        assert!(
            tail.contains("Permission denied"),
            "the job did not report a permission error: {tail:?}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_timeout_kills_the_process() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        // `tail -f` is a read-only binary that never finishes on its own.
        let file = dir.path().join("tail-me.txt");
        std::fs::write(&file, "x\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["tail", "-f", &path]),
                // A second rather than 300 ms: the job is a `tail` that only ends when the runner
                // kills it, and three hundred milliseconds is inside the range where a loaded
                // machine decides what happened. The property is "a job past its limit is killed
                // and marked", and a second states it with room.
                timeout: Duration::from_millis(1_000),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert!(
            outcome.timed_out,
            "the run ended without the timeout: exit {:?}, signal {:?}, {} ms, {} chunk(s)",
            outcome.exit_code, outcome.signal, outcome.duration_ms, outcome.chunks
        );
        assert!(outcome.duration_ms < 5_000);
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancel_kills_the_process() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let file = dir.path().join("wait.txt");
        std::fs::write(&file, "x\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let argv = argv(&["tail", "-f", &path]);
        let spec = JobSpec {
            cwd: None,
            machine_id: &machine,
            spill_root: dir.path(),
            data_dir: dir.path(),
            argv: &argv,
            timeout: Duration::from_secs(30),
            egress: crate::egress::EgressMode::Off,
            network_policy: aerie_policy::NetworkPolicy::None,
            allowlist: None,
            job_id: None,
            grant: None,
            container: None,
            sink: None,
            cancel: Some(&receiver),
            secrets: &[],
        };
        let bundle = bundle();
        let caps = caps();
        let running = run(&config, &bundle, &caps, &store, &spec);
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = sender.send(Some(Cancel::Owner));
        };
        let (outcome, ()) = tokio::join!(running, cancel);
        let outcome = outcome.unwrap();
        assert!(outcome.cancelled);
        assert!(!outcome.timed_out);
        assert_eq!(outcome.signal, Some(9));
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_partial_freeze_report_is_written_and_never_dropped() {
        let (store, dir, machine) = fixture().await;
        let report = crate::freeze::Report {
            frozen: false,
            live_processes: 2,
            running_processes: 1,
            listening_sockets: 1,
        };
        freeze_before_kill(&store, &machine, "job-1", Some(0), |_| Ok(report)).await;
        let rows = audit_rows(&store).await;
        let (action, detail) = rows
            .iter()
            .find(|(action, _)| action == "job.frozen")
            .expect("no job.frozen row");
        assert_eq!(action, "job.frozen");
        assert_eq!(detail["job_id"], "job-1");
        assert_eq!(detail["frozen"], false);
        assert_eq!(detail["live_processes"], 2);
        assert_eq!(detail["running_processes"], 1);
        assert_eq!(detail["listening_sockets"], 1);

        // A failed freeze is recorded as well, so no report is dropped
        // silently.
        freeze_before_kill(&store, &machine, "job-2", Some(0), |_| {
            Err(AerieError::PolicyDenied(
                "the test revoke refused".to_owned(),
            ))
        })
        .await;
        let rows = audit_rows(&store).await;
        let (_, detail) = rows
            .iter()
            .rev()
            .find(|(action, _)| action == "job.frozen")
            .expect("no job.frozen row for the failed freeze");
        assert_eq!(detail["job_id"], "job-2");
        assert_eq!(detail["frozen"], false);
        assert!(
            detail["error"]
                .as_str()
                .is_some_and(|text| text.contains("the test revoke refused")),
            "the row does not hold the error: {detail}"
        );
        let _ = dir;
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_frozen_job_is_held_until_the_owner_releases_it() {
        let (store, dir, machine) = fixture().await;
        let data_dir = dir.path().to_path_buf();
        let root = data_dir.clone();
        let held_store = store.clone();
        let held = tokio::spawn(async move {
            hold_frozen_job(&held_store, &root, &machine, "job-7", "freeze complete").await;
        });
        // The hold writes the file and then waits, so the wait has no deadline
        // and the file is there for an operator to read.
        for _ in 0..40 {
            if crate::hold::is_held(&data_dir, "job-7") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            crate::hold::is_held(&data_dir, "job-7"),
            "no hold was written"
        );
        assert!(!held.is_finished(), "the hold has no deadline");
        let actions: Vec<String> = audit_rows(&store)
            .await
            .iter()
            .map(|(action, _)| action.clone())
            .collect();
        assert!(
            actions.iter().any(|action| action == "job.held"),
            "{actions:?}"
        );

        crate::hold::release(&data_dir, "job-7").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), held)
            .await
            .expect("the release ends the hold")
            .unwrap();
        assert!(
            !crate::hold::is_held(&data_dir, "job-7"),
            "the hold files are cleared after the release"
        );
        let actions: Vec<String> = audit_rows(&store)
            .await
            .iter()
            .map(|(action, _)| action.clone())
            .collect();
        assert!(
            actions.iter().any(|action| action == "job.released"),
            "{actions:?}"
        );
    }

    /// Waits for the runner to write the hold for one job, with the test's own deadline.
    async fn wait_for_hold(data_dir: &std::path::Path, job_id: &str) -> bool {
        for _ in 0..400 {
            if crate::hold::is_held(data_dir, job_id) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        false
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unclassified_cancel_freezes_holds_and_kills_on_release() {
        let (store, dir, machine) = fixture().await;
        // The sandbox wrapper builds the plain binary on first use. That build is the test
        // harness's and must not count against the deadline below.
        let _ = crate::sandbox::agent_binary();
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let file = dir.path().join("wait.txt");
        std::fs::write(&file, "x\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let argv = argv(&["tail", "-f", &path]);
        let spec = JobSpec {
            cwd: None,
            machine_id: &machine,
            spill_root: dir.path(),
            data_dir: dir.path(),
            argv: &argv,
            timeout: Duration::from_secs(30),
            egress: crate::egress::EgressMode::Off,
            network_policy: aerie_policy::NetworkPolicy::None,
            allowlist: None,
            job_id: Some("job-frozen"),
            grant: None,
            container: None,
            sink: None,
            cancel: Some(&receiver),
            secrets: &[],
        };
        let bundle = bundle();
        let caps = caps();
        let running = run(&config, &bundle, &caps, &store, &spec);
        let control = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = sender.send(Some(Cancel::Unclassified));
            let held = wait_for_hold(dir.path(), "job-frozen").await;
            assert!(held, "the freeze wrote no hold");
            // The kill decision is the one the lane had before the resume existed.
            crate::hold::release(dir.path(), "job-frozen").unwrap();
        };
        let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            tokio::join!(running, control)
        })
        .await
        .expect("the held job did not end before the deadline");
        let outcome = outcome.unwrap();
        assert!(outcome.cancelled, "the job must still end cancelled");
        assert!(
            !outcome.timed_out,
            "the group must be killed by the decision and not by the clock"
        );

        let job = newest_job(&store).await;
        let rows = audit_rows(&store).await;
        let (_, detail) = rows
            .iter()
            .find(|(action, _)| action == "job.frozen")
            .expect("an unclassified cancel wrote no job.frozen row");
        assert_eq!(detail["job_id"], job);
        // The job installs no allowlist, so there is nothing to revoke and the freeze proceeds.
        assert_eq!(detail["frozen"], true, "{detail}");
        assert!(detail["live_processes"].is_u64());
        assert!(detail["running_processes"].is_u64());
        assert!(detail["listening_sockets"].is_u64());
        let actions: Vec<String> = rows.iter().map(|(action, _)| action.clone()).collect();
        assert!(
            actions.iter().any(|action| action == "job.held"),
            "{actions:?}"
        );
        assert!(
            actions.iter().any(|action| action == "job.released"),
            "{actions:?}"
        );
        assert!(
            !actions.iter().any(|action| action == "job.resumed"),
            "{actions:?}"
        );
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_resumed_job_keeps_the_output_on_both_sides_of_the_freeze() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        // The sandbox wrapper builds the plain binary on first use. That build is the test
        // harness's and must not count against the deadline below.
        let _ = crate::sandbox::agent_binary();
        let cwd = dir.path().to_string_lossy().into_owned();
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![cwd.clone()];
        // A script is the shortest job that writes, waits, and then ends by its own status. A shell
        // string is R3 and the policy refuses it.
        let script = dir.path().join("resume.sh");
        std::fs::write(
            &script,
            "echo before the freeze\nsleep 2\necho after the freeze\nexit 7\n",
        )
        .unwrap();
        let path = script.to_string_lossy().into_owned();
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let (sink, mut chunks) = tokio::sync::mpsc::unbounded_channel();
        let argv = argv(&["sh", &path]);
        // A shell that runs a script is destructive to the classifier and needs the approval that
        // a real owner would give.
        let grant = signed_grant("a-resume", &machine, &argv, aerie_core::now_unix() + 600);
        let spec = JobSpec {
            cwd: Some(&cwd),
            machine_id: &machine,
            spill_root: dir.path(),
            data_dir: dir.path(),
            argv: &argv,
            timeout: Duration::from_secs(30),
            egress: crate::egress::EgressMode::Off,
            network_policy: aerie_policy::NetworkPolicy::None,
            allowlist: None,
            job_id: Some("job-resumed"),
            grant: Some(&grant),
            container: None,
            sink: Some(&sink),
            cancel: Some(&receiver),
            secrets: &[],
        };
        let bundle = bundle();
        let caps = caps();
        let running = run(&config, &bundle, &caps, &store, &spec);
        let control = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = sender.send(Some(Cancel::Unclassified));
            let held = wait_for_hold(dir.path(), "job-resumed").await;
            assert!(held, "the freeze wrote no hold");
            crate::hold::resume(dir.path(), "job-resumed").unwrap();
        };
        let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            tokio::join!(running, control)
        })
        .await
        .expect("the resumed job did not end before the deadline");
        let outcome = outcome.unwrap();
        assert!(
            !outcome.cancelled,
            "a resumed job ends by its own status and not as cancelled"
        );
        assert!(
            !outcome.timed_out,
            "the resumed job must not reach the clock"
        );
        assert_eq!(
            outcome.exit_code,
            Some(7),
            "the job did not end by its own exit status"
        );
        drop(sink);
        let text = collected(&mut chunks).await;
        let before = text
            .find("before the freeze")
            .unwrap_or_else(|| panic!("the output before the freeze is missing: {text:?}"));
        let after = text
            .find("after the freeze")
            .unwrap_or_else(|| panic!("the output after the freeze is missing: {text:?}"));
        assert!(before < after, "the two halves are out of order: {text:?}");

        let actions: Vec<String> = audit_rows(&store)
            .await
            .iter()
            .map(|(action, _)| action.clone())
            .collect();
        for action in [
            "job.frozen",
            "job.held",
            "job.resume_decided",
            "job.resumed",
        ] {
            assert!(
                actions.iter().any(|row| row == action),
                "{action} is missing: {actions:?}"
            );
        }
        assert!(
            !actions.iter().any(|action| action == "job.released"),
            "a resume is not a release: {actions:?}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_job_creates_no_row() {
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig::default();
        let result = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["rm", "-rf", "/var/tmp/x"]),
                timeout: Duration::from_secs(5),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await;
        assert!(result.is_err());
        let jobs = job_count(&store).await;
        assert_eq!(jobs, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn a_successful_job_writes_started_and_finished_audit_rows() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello from aerie\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["cat", &path]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        let job = newest_job(&store).await;
        let rows: Vec<_> = audit_rows(&store)
            .await
            .into_iter()
            .filter(|(_, detail)| detail["job_id"] == job.as_str())
            .collect();
        let actions: Vec<&str> = rows.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(actions, ["job.started", "job.finished"]);
        let (_, started) = &rows[0];
        assert_eq!(started["argv_len"], 2);
        assert_eq!(started["risk_class"], "R0");
        assert!(
            started.get("argv").is_none(),
            "the vector must not be logged"
        );
        let (_, finished) = &rows[1];
        assert_eq!(finished["status"], "exited");
        assert_eq!(finished["exit_code"], 0);
        store.close().await;
    }

    // The helper this test needs is Unix-only.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_job_that_changes_a_protected_file_has_it_put_back() {
        let (store, dir, machine) = fixture().await;
        let root = dir.path().to_string_lossy().into_owned();
        let protected = dir.path().join("authorized_keys");
        std::fs::write(&protected, "ssh-ed25519 AAAA owner\n").unwrap();
        let path = protected.to_string_lossy().into_owned();
        crate::persist::record(
            dir.path(),
            std::slice::from_ref(&path),
            crate::persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        let config = AgentConfig {
            allowed_roots: vec![root],
            data_dir: Some(dir.path().to_path_buf()),
            persist: crate::config::PersistConfig {
                paths: vec![path.clone()],
                interval_secs: 5,
                history_keep: crate::persist::DEFAULT_HISTORY_KEEP,
            },
            ..AgentConfig::default()
        };

        // The file changes outside the job, which is the case the check exists
        // for: something edited it and no approval covers the edit. The job
        // itself is benign, and the check runs after it.
        std::fs::write(&protected, "").unwrap();
        run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["ls"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(&protected).unwrap(),
            "ssh-ed25519 AAAA owner\n",
            "the protected file was not restored"
        );
        let rows: Vec<_> = audit_rows(&store)
            .await
            .into_iter()
            .filter(|(action, _)| action == "persist.reverted")
            .collect();
        assert_eq!(rows.len(), 1, "the revert was not audited");
        let (_, detail) = &rows[0];
        assert_eq!(detail["path"], path.as_str());
        assert_eq!(detail["reverted"], true);
        assert_ne!(detail["found"], detail["expected"]);
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_with_no_baseline_leaves_the_files_alone() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello\n").unwrap();
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            data_dir: Some(dir.path().to_path_buf()),
            ..AgentConfig::default()
        };
        std::fs::write(&file, "").unwrap();
        run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["ls"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "",
            "a machine with no baseline touched the file"
        );
        let rows: Vec<_> = audit_rows(&store)
            .await
            .into_iter()
            .filter(|(action, _)| action == "persist.reverted")
            .collect();
        assert!(rows.is_empty(), "a revert ran with no baseline");
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_job_writes_a_refused_row_and_no_started_row() {
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig::default();
        let result = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["rm", "-rf", "/var/tmp/x"]),
                timeout: Duration::from_secs(5),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await;
        assert!(result.is_err());
        let rows = audit_rows(&store).await;
        let actions: Vec<&str> = rows.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(actions, ["job.refused"]);
        assert!(rows[0].1["reason"].as_str().is_some_and(|reason| {
            reason.contains("per-action approval") && reason.contains("carries none")
        }));
        store.close().await;
    }

    /// Returns true when the process exists and is not a zombie.
    #[cfg(target_os = "linux")]
    fn is_alive(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        stat.rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().next())
            != Some("Z")
    }

    /// A command that exits can leave a child in its group. The runner kills
    /// the child and records the leak, and the exit status stays zero.
    ///
    /// `find` is read-only to the classifier, and it runs the shell as its own
    /// child. The shell starts a daemon, records its identifier, and exits. The
    /// daemon redirects its output, so it does not hold the job's pipes open.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_job_runs_in_the_directory_that_the_hub_named() {
        // The hub sends a directory, the guard approves it, and the runner has
        // to use it. A job that silently ran somewhere else would do the right
        // work in the wrong place.
        let (store, dir, machine) = fixture().await;
        let inside = dir.path().join("project");
        std::fs::create_dir_all(&inside).unwrap();
        let config = AgentConfig {
            data_dir: Some(dir.path().to_path_buf()),
            allowed_roots: vec![dir.path().display().to_string()],
            egress: crate::egress::EgressMode::Off,
            ..AgentConfig::default()
        };
        let cwd = inside.display().to_string();
        let spec = JobSpec {
            cwd: Some(&cwd),
            machine_id: &machine,
            spill_root: &dir.path().join("spill"),
            data_dir: dir.path(),
            argv: &argv(&["pwd"]),
            timeout: std::time::Duration::from_secs(10),
            egress: crate::egress::EgressMode::Off,
            network_policy: aerie_policy::NetworkPolicy::None,
            allowlist: None,
            job_id: None,
            grant: None,
            container: None,
            sink: None,
            cancel: None,
            secrets: &[],
        };
        let outcome = run(&config, &bundle(), &caps(), &store, &spec)
            .await
            .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        use sqlx::Row;
        let row = sqlx::query("SELECT cwd FROM jobs ORDER BY created_at DESC LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        let recorded: String = row.get("cwd");
        assert_eq!(recorded, cwd);
    }

    // `is_alive` asks the kernel about a process group, which is a Unix question.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_job_that_leaves_a_child_behind_records_and_kills_it() {
        let (store, dir, machine) = fixture().await;
        let mut config = grant_config(dir.path());
        config.allowed_roots = vec![dir.path().to_string_lossy().into_owned()];
        let pid_file = dir.path().join("child.pid");
        let script = format!(
            "sleep 30 >/dev/null 2>&1 & echo $! > '{}'; exit 0",
            pid_file.display()
        );
        let command = argv(&[
            "find",
            ".",
            "-maxdepth",
            "0",
            "-exec",
            "sh",
            "-c",
            &script,
            ";",
        ]);
        let grant = signed_grant("a-7", &machine, &command, aerie_core::now_unix() + 300);
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &command,
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: Some(&grant),
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        // The leak does not change the leader's status.
        assert_eq!(outcome.exit_code, Some(0));
        assert!(!outcome.timed_out);

        let job = newest_job(&store).await;
        let rows = audit_rows(&store).await;
        let orphan = rows
            .iter()
            .find(|(action, detail)| {
                action == "job.orphans_killed" && detail["job_id"] == job.as_str()
            })
            .unwrap_or_else(|| panic!("no orphan row for {job}: {rows:?}"));
        assert!(
            orphan.1["survivors"].as_u64().unwrap_or(0) >= 1,
            "row was {:?}",
            orphan.1
        );

        let child: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut alive = true;
        for _ in 0..100 {
            alive = is_alive(child);
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive, "child {child} survived the job");
        store.close().await;
    }

    #[tokio::test]
    async fn a_job_under_the_limit_script_runs_and_exits_zero() {
        if !crate::sandbox::setpriv_available() {
            eprintln!("skipped: setpriv is not installed, so no job runs here");
            return;
        }
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            sandbox: crate::sandbox::Rules {
                cpu_seconds: Some(60),
                memory_bytes: Some(1024 * 1024 * 1024),
                open_files: Some(256),
                processes: Some(4096),
                ..crate::sandbox::Rules::default()
            },
            ..AgentConfig::default()
        };
        let outcome = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["ls"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        store.close().await;
    }

    #[tokio::test]
    async fn an_allowlist_job_without_an_allowlist_is_refused() {
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let error = run(
            &config,
            &bundle(),
            &caps(),
            &store,
            &JobSpec {
                machine_id: &machine,
                cwd: None,
                spill_root: dir.path(),
                data_dir: dir.path(),
                argv: &argv(&["ls"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Netns,
                network_policy: aerie_policy::NetworkPolicy::Allowlist,
                allowlist: None,
                job_id: None,
                grant: None,
                container: None,
                sink: None,
                cancel: None,
                secrets: &[],
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)), "{error}");
        assert_eq!(job_count(&store).await, 0);
        store.close().await;
    }
}
