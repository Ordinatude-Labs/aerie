//! The job runner.
//!
//! A job is an argument vector, never a shell string, so there is no quoting to
//! get wrong and no second parse. The runner:
//!
//! 1. Classifies the vector and asks the policy engine.
//! 2. Refuses anything that needs an approval the caller does not hold. In this
//!    phase there is no grant path, so every R2 and R3 action is refused.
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
use tokio::io::AsyncReadExt;

use crate::config::AgentConfig;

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
    bundle: &PolicyBundle,
    capabilities: &aerie_policy::CapabilitySet,
    argv: &[String],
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
            // A destructive action needs a grant. This phase has no grant path,
            // so it is refused rather than queued.
            if risk.always_needs_approval() {
                return Ok((
                    Decision::deny(
                        format!(
                            "{} needs a per-action approval, and this agent has no approval \
                             channel yet",
                            risk.label()
                        ),
                        false,
                    ),
                    *risk,
                ));
            }
            Ok((decision, *risk))
        }
    }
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
        /// The bytes as they arrived.
        data: Vec<u8>,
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
    /// The directory that holds spilled output.
    pub spill_root: &'a std::path::Path,
    /// The command and its arguments. No shell is involved.
    pub argv: &'a [String],
    /// The wall-clock limit.
    pub timeout: Duration,
    /// How to isolate the job from the network.
    pub egress: crate::egress::EgressMode,
    /// The job identifier. The hub assigns one; a local run gets a new one.
    pub job_id: Option<&'a str>,
    /// Where the events go, when a caller is watching.
    pub sink: Option<&'a EventSink>,
    /// Set to true when the caller wants the process tree killed.
    pub cancel: Option<&'a tokio::sync::watch::Receiver<bool>>,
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
        argv,
        timeout,
        job_id,
        sink,
        cancel,
        egress,
    } = spec;
    let (decision, risk) = authorise(bundle, capabilities, argv)?;
    if !decision.is_allowed() {
        tracing::warn!(reason = decision.reason(), "job refused by policy");
        return Err(AerieError::PolicyDenied(decision.reason().to_owned()));
    }

    jobs::ensure_local_machine(store.pool(), machine_id).await?;

    // The classifier saw `argv`. The wrapper is added after the decision, so a
    // job can never hide behind `unshare`.
    let launch = crate::egress::wrap(*egress, argv)?;
    let job_id = job_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let cwd = config
        .allowed_roots
        .first()
        .cloned()
        .unwrap_or_else(|| ".".to_owned());
    jobs::create_job(
        store.pool(),
        &jobs::NewJob {
            machine_id,
            conversation_id: None,
            argv,
            cwd: &cwd,
            env_json: "{}",
            risk_class: risk.as_str(),
            network_policy: "none",
            requested_by: None,
        },
        &job_id,
    )
    .await?;
    jobs::mark_running(store.pool(), &job_id).await?;

    let started = Instant::now();
    let mut command = tokio::process::Command::new(&launch[0]);
    command
        .args(&launch[1..])
        .current_dir(&cwd)
        .stdin(Stdio::null())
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

    let mut child = command
        .spawn()
        .map_err(|e| AerieError::Storage(format!("spawn {}: {e}", argv[0])))?;

    let chunks = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Some(sink) = sink
        && let Some(pid) = child.id()
    {
        let _ = sink.send(RunnerEvent::Started { pid });
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Three outcomes race: the streams end, the clock runs out, or the caller
    // cancels. Whichever wins, the process group is killed before the wait, so a
    // grandchild cannot keep the pipe open.
    let stopped = tokio::select! {
        result = pump(store, spill_root, &job_id, stdout, stderr, &chunks, *sink) => {
            result?;
            None
        }
        () = tokio::time::sleep(*timeout) => Some(Stop::Timeout),
        () = wait_for_cancel(*cancel) => Some(Stop::Cancel),
    };
    if stopped.is_some() {
        let _ = kill_group(&child);
    }
    let timed_out = matches!(stopped, Some(Stop::Timeout));
    let cancelled = matches!(stopped, Some(Stop::Cancel));

    let status = child
        .wait()
        .await
        .map_err(|e| AerieError::Storage(format!("wait: {e}")))?;
    let finished = if cancelled {
        JobStatus::Cancelled
    } else if timed_out {
        JobStatus::Failed
    } else if status.success() {
        JobStatus::Exited
    } else {
        JobStatus::Failed
    };
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal = None;
    jobs::finish_job(store.pool(), &job_id, finished, status.code(), signal).await?;

    Ok(RunOutcome {
        exit_code: status.code(),
        signal,
        timed_out,
        cancelled,
        chunks: chunks.load(std::sync::atomic::Ordering::Relaxed),
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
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
    /// The caller asked for a cancel.
    Cancel,
}

/// Resolves when the caller cancels, or never when nobody is watching.
async fn wait_for_cancel(cancel: Option<&tokio::sync::watch::Receiver<bool>>) {
    let Some(cancel) = cancel else {
        std::future::pending::<()>().await;
        return;
    };
    let mut cancel = cancel.clone();
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
            return;
        }
    }
}

async fn pump(
    store: &aerie_store::Store,
    spill_root: &std::path::Path,
    job_id: &str,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    chunks: &std::sync::Arc<std::sync::atomic::AtomicU64>,
    sink: Option<&EventSink>,
) -> Result<()> {
    let mut tasks = Vec::new();
    if let Some(stdout) = stdout {
        tasks.push(tokio::spawn(read_stream(
            store.clone(),
            spill_root.to_path_buf(),
            job_id.to_owned(),
            Stream::Stdout,
            Box::new(stdout),
            std::sync::Arc::clone(chunks),
            sink.cloned(),
        )));
    }
    if let Some(stderr) = stderr {
        tasks.push(tokio::spawn(read_stream(
            store.clone(),
            spill_root.to_path_buf(),
            job_id.to_owned(),
            Stream::Stderr,
            Box::new(stderr),
            std::sync::Arc::clone(chunks),
            sink.cloned(),
        )));
    }
    for task in tasks {
        task.await
            .map_err(|e| AerieError::Internal(format!("output task: {e}")))??;
    }
    Ok(())
}

async fn read_stream(
    store: aerie_store::Store,
    spill_root: std::path::PathBuf,
    job_id: String,
    stream: Stream,
    mut reader: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    chunks: std::sync::Arc<std::sync::atomic::AtomicU64>,
    sink: Option<EventSink>,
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
        jobs::append_output(
            store.pool(),
            &spill_root,
            &job_id,
            seq,
            stream,
            &buffer[..read],
        )
        .await?;
        // The chunk counter is per job and only feeds the outcome. The sequence
        // number in the event is per stream.
        let _ = chunks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(sink) = &sink {
            let _ = sink.send(RunnerEvent::Chunk {
                seq: u64::try_from(seq).unwrap_or(0),
                stream,
                data: buffer[..read].to_vec(),
            });
        }
        seq += 1;
    }
    Ok(())
}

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

    #[test]
    fn a_read_is_authorised() {
        let (decision, risk) = authorise(&bundle(), &caps(), &argv(&["ls"])).unwrap();
        assert!(decision.is_allowed());
        assert_eq!(risk, RiskClass::R0);
    }

    #[test]
    fn a_destructive_action_is_refused_even_in_allow_all() {
        // A delete outside the allowed roots is R2, so it needs a grant.
        let (decision, risk) =
            authorise(&bundle(), &caps(), &argv(&["rm", "-rf", "/var/tmp/x"])).unwrap();
        assert!(!decision.is_allowed());
        assert_eq!(risk, RiskClass::R2);
        assert!(decision.reason().contains("per-action approval"));
    }

    #[test]
    fn a_critical_action_is_refused() {
        let (decision, risk) = authorise(&bundle(), &caps(), &argv(&["sudo", "ls"])).unwrap();
        assert!(!decision.is_allowed());
        assert_eq!(risk, RiskClass::R3);
        assert!(decision.reason().contains("per-action approval"));
    }

    #[test]
    fn a_hard_deny_is_refused_with_the_reason() {
        let (decision, _) = authorise(&bundle(), &caps(), &argv(&["rm", "-rf", "/"])).unwrap();
        assert!(!decision.is_allowed());
        assert!(decision.reason().contains("hard deny"));
    }

    #[test]
    fn a_missing_capability_is_refused() {
        let read_only = CapabilitySet::baseline();
        let (decision, _) = authorise(&bundle(), &read_only, &argv(&["touch", "/tmp/x"])).unwrap();
        assert!(!decision.is_allowed());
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
                spill_root: dir.path(),
                argv: &argv(&["sh", "-c", "echo hello"]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                job_id: None,
                sink: None,
                cancel: None,
            },
        )
        .await;
        assert!(outcome.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_only_job_runs_and_records_output() {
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
                spill_root: dir.path(),
                argv: &argv(&["cat", &path]),
                timeout: Duration::from_secs(10),
                egress: crate::egress::EgressMode::Off,
                job_id: None,
                sink: None,
                cancel: None,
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
    async fn a_timeout_kills_the_process() {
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
                spill_root: dir.path(),
                argv: &argv(&["tail", "-f", &path]),
                timeout: Duration::from_millis(300),
                egress: crate::egress::EgressMode::Off,
                job_id: None,
                sink: None,
                cancel: None,
            },
        )
        .await
        .unwrap();
        assert!(outcome.timed_out);
        assert!(outcome.duration_ms < 5_000);
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancel_kills_the_process() {
        let (store, dir, machine) = fixture().await;
        let config = AgentConfig {
            allowed_roots: vec![dir.path().to_string_lossy().into_owned()],
            ..AgentConfig::default()
        };
        let file = dir.path().join("wait.txt");
        std::fs::write(&file, "x\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let argv = argv(&["tail", "-f", &path]);
        let spec = JobSpec {
            machine_id: &machine,
            spill_root: dir.path(),
            argv: &argv,
            timeout: Duration::from_secs(30),
            egress: crate::egress::EgressMode::Off,
            job_id: None,
            sink: None,
            cancel: Some(&receiver),
        };
        let bundle = bundle();
        let caps = caps();
        let running = run(&config, &bundle, &caps, &store, &spec);
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = sender.send(true);
        };
        let (outcome, ()) = tokio::join!(running, cancel);
        let outcome = outcome.unwrap();
        assert!(outcome.cancelled);
        assert!(!outcome.timed_out);
        assert_eq!(outcome.signal, Some(9));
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
                spill_root: dir.path(),
                argv: &argv(&["rm", "-rf", "/var/tmp/x"]),
                timeout: Duration::from_secs(5),
                egress: crate::egress::EgressMode::Off,
                job_id: None,
                sink: None,
                cancel: None,
            },
        )
        .await;
        assert!(result.is_err());
        let jobs = job_count(&store).await;
        assert_eq!(jobs, 0);
        store.close().await;
    }
}
