//! The agent side of the freeze stage in the unknown-failure lane.
//!
//! A freeze is not a kill. The process state is evidence, so the processes stay
//! alive and stopped. The steps run in one order:
//!
//! 1. Revoke the egress allowlist, so the next packet is dropped.
//! 2. `SIGSTOP` the whole process group.
//! 3. Write `1` to `cgroup.freeze`, when a cgroup path is given.
//! 4. Verify the stop and report the live process count and the listening
//!    sockets.
//!
//! The order matters. A job that still holds an egress window keeps writing
//! while the orchestration plane believes it is stopped. [`EgressRevoke`] makes
//! the order testable without root.
//!
//! Every fallible step names itself in the error, so a failed freeze says which
//! step failed.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use aerie_core::{AerieError, Result};

/// The file that freezes a cgroup, relative to the cgroup path.
pub const CGROUP_FREEZE_FILE: &str = "cgroup.freeze";

/// The step name for the egress revoke.
const STEP_EGRESS: &str = "egress revoke";
/// The step name for the process group stop.
const STEP_STOP: &str = "stop";
/// The step name for the cgroup freeze.
const STEP_CGROUP: &str = "cgroup freeze";
/// The step name for the verify.
const STEP_VERIFY: &str = "verify";
/// The step name for the process group resume.
///
/// A resume is the answer to a hold: the runner freezes an unclassified stop, waits for the
/// owner's decision, and sends `SIGCONT` when the decision is
/// [`crate::hold::Decision::Resume`]. The runner freezes no cgroup yet, so only the tests
/// prove the thaw that a cgroup freeze would need.
const STEP_RESUME: &str = "resume";

/// One freeze, with the reason that the audit trail needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Freeze {
    /// The process group identifier. The group leader holds the same identifier
    /// when the runner starts the job with `process_group(0)`.
    pub pgid: u32,
    /// The cgroup path, when the job runs inside a cgroup.
    pub cgroup: Option<PathBuf>,
    /// Why the lane froze the job.
    pub reason: String,
}

impl Freeze {
    /// Creates a freeze for one process group.
    #[must_use]
    pub fn new(pgid: u32, cgroup: Option<&Path>, reason: &str) -> Self {
        Self {
            pgid,
            cgroup: cgroup.map(Path::to_path_buf),
            reason: reason.to_owned(),
        }
    }

    /// Freezes the process group in the fixed order.
    ///
    /// # Errors
    ///
    /// Returns an error that names the step that failed. A revoke that fails
    /// stops the freeze before the signal, so the job keeps running with egress
    /// until a caller decides what to do.
    pub fn freeze(&self, egress: &mut dyn EgressRevoke) -> Result<Report> {
        freeze(self.pgid, self.cgroup.as_deref(), egress)
    }

    /// Sends `SIGCONT` to the process group.
    ///
    /// # Errors
    ///
    /// Returns an error that names the resume step, for example when the group
    /// no longer exists.
    pub fn resume(&self) -> Result<()> {
        resume(self.pgid)
    }

    /// Writes `0` to `cgroup.freeze` for the frozen cgroup.
    ///
    /// Returns false when the file is absent, which a cgroup v1 host does.
    ///
    /// # Errors
    ///
    /// Returns an error that names the thaw step when the file exists and the
    /// write fails.
    #[allow(
        dead_code,
        reason = "the runner freezes no cgroup yet, so only the tests call the thaw"
    )]
    pub fn thaw(&self) -> Result<bool> {
        match self.cgroup.as_deref() {
            Some(cgroup) => thaw(cgroup),
            None => Ok(false),
        }
    }
}

/// Revokes the egress allowlist of one job.
///
/// A real implementation deletes the ruleset. A test implementation records the
/// call, so a test can prove that the revoke runs before the signal without
/// root.
pub trait EgressRevoke {
    /// Revokes the allowlist.
    ///
    /// The implementation returns the cause only. [`freeze`] adds the step name.
    ///
    /// # Errors
    ///
    /// Returns an error when the ruleset cannot be removed. The freeze then
    /// stops before the signal.
    fn revoke(&mut self) -> Result<()>;
}

/// Deletes the nftables table that the job namespace holds.
///
/// The table name comes from [`crate::nft::render`], so the revoke and the
/// writer cannot drift apart. A job runs inside a network namespace, so the
/// revoke enters that namespace through `nsenter`. The table is visible only
/// there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NftRevoke {
    namespace: Option<PathBuf>,
}

impl NftRevoke {
    /// Targets the network namespace of a job group.
    ///
    /// Every process in the group shares one namespace, so the group leader
    /// names it. When the namespace path is absent, the job never entered a
    /// namespace and no allowlist exists, so the revoke succeeds.
    #[must_use]
    pub fn for_group(pgid: u32) -> Self {
        Self {
            namespace: Some(PathBuf::from(format!("/proc/{pgid}/ns/net"))),
        }
    }
}

impl EgressRevoke for NftRevoke {
    fn revoke(&mut self) -> Result<()> {
        let prefix = match self.namespace.as_deref() {
            None => Vec::new(),
            Some(namespace) => {
                if !namespace.exists() {
                    return Ok(());
                }
                let path = namespace.display().to_string();
                vec![
                    "nsenter".to_owned(),
                    "--net".to_owned(),
                    path,
                    "--".to_owned(),
                ]
            }
        };
        // The existing code owns the availability check and the table name.
        crate::nft::ensure_available()?;
        let (family, name) = egress_table()?;
        let words = revoke_words(&prefix, &family, &name);
        let Some((program, args)) = words.split_first() else {
            return Err(AerieError::Internal(
                "the egress revoke built no command".to_owned(),
            ));
        };
        let output = std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                if error.kind() == ErrorKind::NotFound {
                    AerieError::Config(format!(
                        "cannot run `{program}` to delete the egress table: {error}"
                    ))
                } else {
                    AerieError::Config(format!("cannot run the egress command: {error}"))
                }
            })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        // A table that is already gone means the egress is revoked. cgroup v1
        // and a namespace without an allowlist both land here.
        if stderr.contains("No such file or directory") {
            return Ok(());
        }
        let reason = stderr.lines().next().unwrap_or("no message").trim();
        Err(AerieError::PolicyDenied(format!(
            "nft refused to delete the egress table {family} {name}: {reason}"
        )))
    }
}

/// A revoke for a job that installed no allowlist.
///
/// The egress ruleset exists only when the job asked for an allowlist policy, so a job with
/// `NetworkPolicy::None` has no table to delete. The step still runs first and still succeeds,
/// because a freeze must not fail on work that was never done: as an unprivileged agent, `nft`
/// refuses to touch a table that does not exist, and that refusal would discard the evidence.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoEgress;

impl EgressRevoke for NoEgress {
    fn revoke(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Returns the nftables family and name of the egress table.
///
/// The value comes from the ruleset that [`crate::nft::render`] writes, so this
/// module holds no second copy of the name.
fn egress_table() -> Result<(String, String)> {
    let rendered = crate::nft::render(&crate::nft::Allowlist::default());
    rendered
        .lines()
        .next()
        .map(str::trim)
        .and_then(|line| line.strip_prefix("table "))
        .and_then(|rest| rest.strip_suffix(" {"))
        .and_then(|rest| rest.split_once(' '))
        .map(|(family, name)| (family.to_owned(), name.trim().to_owned()))
        .ok_or_else(|| {
            AerieError::Internal(
                "the egress ruleset does not name its table in the form `table <family> <name> {`"
                    .to_owned(),
            )
        })
}

/// Builds the command words for the revoke.
///
/// The prefix holds the `nsenter` wrapper, or nothing on a job that runs in the
/// current namespace. The words after the prefix are the `nft` call.
fn revoke_words(prefix: &[String], family: &str, name: &str) -> Vec<String> {
    let mut words = prefix.to_vec();
    for part in ["nft", "delete", "table", family, name] {
        words.push(part.to_owned());
    }
    words
}

/// Freezes one process group in the fixed order.
///
/// The revoke runs first, then the stop, then the cgroup freeze, then the
/// verify. The report is the result of the verify.
///
/// # Errors
///
/// Returns an error that names the step that failed.
pub fn freeze(pgid: u32, cgroup: Option<&Path>, egress: &mut dyn EgressRevoke) -> Result<Report> {
    egress
        .revoke()
        .map_err(|error| with_step(STEP_EGRESS, error))?;
    signal_group(pgid, rustix::process::Signal::STOP, STEP_STOP)?;
    if let Some(cgroup) = cgroup {
        set_cgroup_freeze(cgroup, "1", STEP_CGROUP)?;
    }
    verify(pgid)
}

/// Sends `SIGCONT` to one process group.
///
/// A hold ends with a decision, and the resume decision brings the group back.
///
/// # Errors
///
/// Returns an error that names the resume step, for example when the group no
/// longer exists.
pub fn resume(pgid: u32) -> Result<()> {
    signal_group(pgid, rustix::process::Signal::CONT, STEP_RESUME)
}

/// Writes `0` to `cgroup.freeze`.
///
/// Returns false when the file is absent, because cgroup v1 has no such file.
/// A missing file is not an error.
///
/// # Errors
///
/// Returns an error that names the thaw step when the file exists and the write
/// fails.
#[allow(
    dead_code,
    reason = "the runner freezes no cgroup yet, so only the tests call the thaw"
)]
pub fn thaw(cgroup: &Path) -> Result<bool> {
    set_cgroup_freeze(cgroup, "0", "cgroup thaw")
}

/// Sends one signal to one process group.
fn signal_group(pgid: u32, signal: rustix::process::Signal, step: &str) -> Result<()> {
    let pid = i32::try_from(pgid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| AerieError::Invalid(format!("{step}: {pgid} is not a process group")))?;
    rustix::process::kill_process_group(pid, signal).map_err(|error| {
        if error == rustix::io::Errno::SRCH {
            AerieError::NotFound(format!("{step}: no process group {pgid} exists"))
        } else {
            AerieError::Internal(format!(
                "{step}: signal the process group {pgid}: {}",
                std::io::Error::from(error)
            ))
        }
    })
}

/// Writes one value to `cgroup.freeze` and returns true when the file exists.
fn set_cgroup_freeze(cgroup: &Path, value: &str, step: &str) -> Result<bool> {
    use std::io::Write as _;
    let path = cgroup.join(CGROUP_FREEZE_FILE);
    // The file must already exist. A create here would fake a cgroup v2 file on
    // a host that has none, so a missing file is reported and left alone.
    let mut file = match std::fs::OpenOptions::new().write(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "{step}: open {}: {error}",
                path.display()
            )));
        }
    };
    file.write_all(value.as_bytes()).map_err(|error| {
        AerieError::Storage(format!("{step}: write {}: {error}", path.display()))
    })?;
    Ok(true)
}

/// Adds the step name to an error and keeps its variant.
fn with_step(step: &str, error: AerieError) -> AerieError {
    match error {
        AerieError::Config(message) => AerieError::Config(format!("{step}: {message}")),
        AerieError::Storage(message) => AerieError::Storage(format!("{step}: {message}")),
        AerieError::Crypto(message) => AerieError::Crypto(format!("{step}: {message}")),
        AerieError::PolicyDenied(message) => AerieError::PolicyDenied(format!("{step}: {message}")),
        AerieError::Protocol(message) => AerieError::Protocol(format!("{step}: {message}")),
        AerieError::NotFound(message) => AerieError::NotFound(format!("{step}: {message}")),
        AerieError::Invalid(message) => AerieError::Invalid(format!("{step}: {message}")),
        AerieError::Cancelled(message) => AerieError::Cancelled(format!("{step}: {message}")),
        AerieError::Busy(message) => AerieError::Busy(format!("{step}: {message}")),
        AerieError::Integrity(message) => AerieError::Integrity(format!("{step}: {message}")),
        AerieError::Internal(message) => AerieError::Internal(format!("{step}: {message}")),
        // The enum is non-exhaustive, so a future variant keeps its own text.
        other => AerieError::Internal(format!("{step}: {other}")),
    }
}

/// The result of a freeze verify.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Report {
    /// True when no process can still run and no socket still listens.
    pub frozen: bool,
    /// The processes in the group that still exist.
    ///
    /// A stopped process is live and is not running. A freeze keeps it that
    /// way on purpose, so this count is evidence and not a failure.
    pub live_processes: u32,
    /// The processes in the group that are not stopped and not a zombie.
    pub running_processes: u32,
    /// The listening sockets that the processes in the group own.
    pub listening_sockets: u32,
}

impl Report {
    /// Returns one line for the hub.
    #[must_use]
    pub fn summary(&self) -> String {
        if self.frozen {
            format!(
                "freeze complete: {} processes held and none running, no listening socket",
                self.live_processes
            )
        } else {
            format!(
                "freeze partial: {} of {} processes still run and {} listening sockets remain",
                self.running_processes, self.live_processes, self.listening_sockets
            )
        }
    }
}

/// Builds a report from the three counts.
///
/// A frozen report needs no running process and no listening socket. A stopped
/// process still counts as live, because a stop is not a kill and its state is
/// the evidence that triage reads. The caller decides what a partial report
/// means.
fn judge(live_processes: u32, running_processes: u32, listening_sockets: u32) -> Report {
    Report {
        frozen: running_processes == 0 && listening_sockets == 0,
        live_processes,
        running_processes,
        listening_sockets,
    }
}

/// Counts the processes and the listening sockets that the group holds.
///
/// # Errors
///
/// Returns an error that names the verify step when `/proc` cannot be read. A
/// platform without `/proc` cannot prove the stop, so the freeze fails rather
/// than call an unproven state complete.
pub fn verify(pgid: u32) -> Result<Report> {
    let members = group_members(pgid)?;
    let running = members.iter().filter(|member| member.1).count();
    let sockets = listening_sockets(&members.iter().map(|(pid, _)| *pid).collect::<Vec<_>>())?;
    Ok(judge(
        u32::try_from(members.len()).unwrap_or(u32::MAX),
        u32::try_from(running).unwrap_or(u32::MAX),
        sockets,
    ))
}

/// Returns the live processes in one group, each with a flag that is true when
/// the process can still run.
///
/// A zombie is not live: it holds no work, and its parent reaps it.
///
/// A task in an **uninterruptible wait** (`D`) cannot run either, and it is not reported as running
/// here. A stop signal sent to it stays pending until the system call it is in returns, and then it
/// stops; between the signal and that moment it executes no user code, so "can it still run" is
/// answered no. The distinction matters in both directions: a stressed machine keeps a task in `D`
/// for as long as its call takes, and calling that "still running" made a freeze report a partial
/// state it had in fact completed (plan §7.49.108, §7.49.232).
#[cfg(target_os = "linux")]
fn group_members(pgid: u32) -> Result<Vec<(u32, bool)>> {
    let entries = std::fs::read_dir("/proc")
        .map_err(|error| AerieError::Internal(format!("{STEP_VERIFY}: read /proc: {error}")))?;
    let mut members = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some((state, group)) = stat_fields(&stat)
            && group == pgid
            && state != 'Z'
        {
            members.push((pid, can_run(state)));
        }
    }
    Ok(members)
}

/// Returns true when a `/proc` state letter means the task can still execute code.
///
/// `T` and `t` are stopped. `D` is an uninterruptible wait, which runs no user code and takes a
/// pending stop as soon as its call returns. `X` is dead. Everything else — `R`, `S`, `I` — can run.
fn can_run(state: char) -> bool {
    !matches!(state, 'T' | 't' | 'D' | 'X')
}

/// A platform without `/proc` cannot verify the stop.
#[cfg(not(target_os = "linux"))]
fn group_members(_pgid: u32) -> Result<Vec<(u32, bool)>> {
    Err(AerieError::Internal(format!(
        "{STEP_VERIFY}: this platform has no /proc, so the stop cannot be verified"
    )))
}

/// Returns the state and the process group from one `/proc/<pid>/stat` body.
///
/// The command name sits in parentheses and can hold a space, so the parse
/// starts after the last `)`.
fn stat_fields(stat: &str) -> Option<(char, u32)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let _parent = fields.next()?;
    let group = fields.next()?.parse().ok()?;
    Some((state, group))
}

/// Counts the listening sockets that the given processes own.
///
/// The inode set comes from `/proc/<pid>/fd`. The listening entries come from
/// `/proc/net/tcp` and `/proc/net/tcp6`, whose state `0A` means LISTEN and
/// whose ninth field is the inode.
///
/// A table that is absent is skipped. A table that exists but cannot be read is
/// an error, because the count would be a guess.
fn listening_sockets(pids: &[u32]) -> Result<u32> {
    let inodes = socket_inodes(pids);
    if inodes.is_empty() {
        return Ok(0);
    }
    let mut count = 0u32;
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(AerieError::Internal(format!(
                    "{STEP_VERIFY}: read {path}: {error}"
                )));
            }
        };
        for line in text.lines().skip(1) {
            let mut fields = line.split_whitespace();
            let _slot = fields.next();
            let _local = fields.next();
            let _remote = fields.next();
            if fields.next() != Some("0A") {
                continue;
            }
            let inode = fields.nth(5).and_then(|field| field.parse::<u64>().ok());
            if inode.is_some_and(|inode| inodes.contains(&inode)) {
                count = count.saturating_add(1);
            }
        }
    }
    Ok(count)
}

/// Returns the socket inodes that the given processes hold open.
fn socket_inodes(pids: &[u32]) -> std::collections::HashSet<u64> {
    let mut inodes = std::collections::HashSet::new();
    for pid in pids {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if let Some(inode) = target
                .to_str()
                .and_then(|text| text.strip_prefix("socket:["))
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok())
            {
                inodes.insert(inode);
            }
        }
    }
    inodes
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A revoke that counts its calls, for the tests that do not check order.
    #[derive(Default)]
    struct Recording {
        calls: u32,
        fail: bool,
    }

    impl EgressRevoke for Recording {
        fn revoke(&mut self) -> Result<()> {
            self.calls = self.calls.saturating_add(1);
            if self.fail {
                return Err(AerieError::PolicyDenied(
                    "the test revoke refused".to_owned(),
                ));
            }
            Ok(())
        }
    }

    /// A revoke that records the child state at the moment of the call.
    struct Probe {
        pgid: u32,
        states: Arc<Mutex<Vec<char>>>,
    }

    impl EgressRevoke for Probe {
        fn revoke(&mut self) -> Result<()> {
            let state = proc_state(self.pgid).unwrap_or('?');
            self.states.lock().unwrap().push(state);
            Ok(())
        }
    }

    /// Spawns one long sleep in its own process group.
    #[cfg(target_os = "linux")]
    fn spawn_sleep() -> (std::process::Child, u32) {
        use std::process::Command;
        let child = Command::new("sh")
            .args(["-c", "sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id();
        // The child sets the group before it execs. Poll for the group, so the
        // test never guesses with a sleep.
        assert!(
            wait_for(SETTLE, || proc_group(pgid) == Some(pgid)),
            "the child did not enter its own process group"
        );
        (child, pgid)
    }

    /// Kills and reaps a test child.
    #[cfg(target_os = "linux")]
    fn clean_up(pgid: u32, child: &mut std::process::Child) {
        if let Some(pid) = i32::try_from(pgid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = child.wait();
    }

    /// Polls a condition with a bounded deadline.
    #[cfg(target_os = "linux")]
    fn wait_for(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if check() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        check()
    }

    /// The longest a test waits for a signal to be visible in `/proc`.
    ///
    /// A stop or a resume takes effect at once, but the observation is a read of
    /// `/proc` from a test thread, and a full workspace run can leave that thread
    /// unscheduled for longer than a short budget allows. The wait is generous
    /// because it is only paid in full when the signal never arrives, which is
    /// the case the test exists to catch.
    const SETTLE: Duration = Duration::from_secs(30);

    /// Returns every member of one process group with its raw state character.
    ///
    /// The test that needs it is Linux-only, like the `/proc` it reads.
    #[cfg(target_os = "linux")]
    fn members(pgid: u32) -> Vec<(u32, char)> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return out;
        };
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
            if let Some((state, group)) = stat_fields(&stat)
                && group == pgid
            {
                out.push((pid, state));
            }
        }
        out.sort_unstable();
        out
    }

    /// Returns the state of one process.
    #[cfg(target_os = "linux")]
    fn proc_state(pid: u32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat_fields(&stat).map(|(state, _)| state)
    }

    /// Returns the process group of one process.
    #[cfg(target_os = "linux")]
    fn proc_group(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat_fields(&stat).map(|(_, group)| group)
    }

    #[test]
    fn the_revoke_runs_nft_once_with_or_without_a_namespace() {
        let plain = revoke_words(&[], "inet", "aerie_egress");
        assert_eq!(plain, ["nft", "delete", "table", "inet", "aerie_egress"]);
        let wrapped = revoke_words(
            &["nsenter".to_owned(), "--net".to_owned(), "ns".to_owned()],
            "inet",
            "aerie_egress",
        );
        assert_eq!(
            wrapped,
            [
                "nsenter",
                "--net",
                "ns",
                "nft",
                "delete",
                "table",
                "inet",
                "aerie_egress"
            ]
        );
        assert_eq!(wrapped.iter().filter(|word| *word == "nft").count(), 1);
    }

    #[test]
    fn the_revoke_targets_the_table_that_the_ruleset_writes() {
        let (family, name) = egress_table().unwrap();
        assert_eq!(family, "inet");
        assert_eq!(name, "aerie_egress");
    }

    #[test]
    fn a_report_with_no_process_and_no_socket_is_frozen() {
        let report = judge(0, 0, 0);
        assert!(report.frozen);
        assert!(report.summary().contains("complete"));
    }

    #[test]
    fn a_held_process_that_cannot_run_is_frozen() {
        let report = judge(3, 0, 0);
        assert!(
            report.frozen,
            "a stop is not a kill, so a held group is frozen"
        );
        assert_eq!(report.live_processes, 3);
        assert_eq!(report.running_processes, 0);
        assert!(report.summary().contains('3'));
        assert!(report.summary().contains("complete"));
    }

    #[test]
    fn a_report_with_a_running_process_is_partial_and_names_the_counts() {
        let report = judge(2, 1, 1);
        assert!(!report.frozen);
        assert_eq!(report.live_processes, 2);
        assert_eq!(report.running_processes, 1);
        assert_eq!(report.listening_sockets, 1);
        assert!(report.summary().contains("partial"));
    }

    #[test]
    fn the_states_that_cannot_run_are_named_and_every_other_one_can() {
        // The defect this pins: a task in an uninterruptible wait was counted as running, so a
        // freeze that had done its job reported itself partial whenever the machine was busy
        // (§7.49.232). The letters are the whole rule, so they are asserted one by one.
        for state in ['T', 't', 'D', 'X'] {
            assert!(!can_run(state), "{state} was called able to run");
        }
        for state in ['R', 'S', 'I', 'W', 'P'] {
            assert!(can_run(state), "{state} was called unable to run");
        }
        // A group of two held tasks and nothing listening is a complete freeze.
        assert!(judge(2, 0, 0).frozen);
        // One that can run is not, whatever else is true.
        assert!(!judge(2, 1, 0).frozen);
    }

    #[test]
    fn a_listening_socket_alone_is_not_frozen() {
        let report = judge(1, 0, 1);
        assert!(
            !report.frozen,
            "a socket that still listens can still write"
        );
    }

    #[test]
    fn a_missing_cgroup_file_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!thaw(dir.path()).unwrap());
        let freeze = Freeze::new(1, Some(dir.path()), "test");
        assert!(!freeze.thaw().unwrap());
    }

    /// Waits for one child to be reported stopped, and says whether it was.
    ///
    /// `waitpid` with `WUNTRACED` is the event the kernel raises when the child
    /// stops, and it is the authoritative answer to "did the stop happen". A poll
    /// of `/proc/<pid>/stat` is a different question — "what does the task look
    /// like right now" — and under container load it can answer `D` for as long
    /// as the task sits in an uninterruptible wait, which is not the same thing
    /// as a stop that did not happen (plan §7.49.108).
    #[cfg(target_os = "linux")]
    fn wait_stopped(pid: u32, limit: Duration) -> bool {
        // The state comes from `/proc` and not from `waitpid`. A stop notification
        // is consumed by the first waiter that reaps it, and this test binary runs
        // its tests in parallel threads that share the process: a `waitpid` here can
        // lose the notification to another test's reaper, or consume one that
        // belongs to another test. Reading the state has no such coupling, and it is
        // the same source `verify` reports from.
        // "Cannot run" and not "is T": a task in an uninterruptible wait has a stop pending and
        // executes nothing until its call returns, which is the state a loaded machine puts it in
        // (§7.49.232). Requiring `T` made the assertion a statement about the machine's load.
        wait_for(limit, || {
            proc_state(pid).is_some_and(|state| !can_run(state))
        })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_freeze_stops_the_group_and_a_resume_brings_it_back() {
        let (mut child, pgid) = spawn_sleep();
        let mut egress = Recording::default();
        let report = freeze(pgid, None, &mut egress).unwrap();
        assert_eq!(egress.calls, 1, "the egress revoke ran once");
        assert!(
            report.live_processes >= 1,
            "a stop is not a kill, so the process still exists"
        );
        assert_eq!(report.listening_sockets, 0);
        assert!(
            wait_stopped(pgid, SETTLE),
            // A timeout here has two causes that need telling apart: the stop never happened, or
            // the process is in a state the kernel will not report as a stop. The state and the
            // report say which, so the next occurrence of this is diagnosable rather than a
            // mystery that a rerun hides.
            "the kernel never reported the child stopped: state {:?}, report frozen {} over {} \
             process(es)",
            proc_state(pgid),
            report.frozen,
            report.live_processes
        );
        // The stop is verified from the same /proc state that the report reads.
        let after = verify(pgid).unwrap();
        assert_eq!(after.live_processes, report.live_processes);
        resume(pgid).unwrap();
        assert!(
            wait_for(SETTLE, || proc_state(pgid) != Some('T')),
            "the child stayed stopped after the resume"
        );
        clean_up(pgid, &mut child);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_egress_revoke_runs_before_the_stop() {
        let (mut child, pgid) = spawn_sleep();
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut egress = Probe {
            pgid,
            states: Arc::clone(&states),
        };
        freeze(pgid, None, &mut egress).unwrap();
        let states = states.lock().unwrap();
        assert_eq!(states.len(), 1, "the revoke ran once");
        assert_ne!(
            states[0], 'T',
            "the revoke ran after the stop, so the order is wrong"
        );
        drop(states);
        assert!(
            wait_stopped(pgid, SETTLE),
            "the kernel never reported the child stopped: state {:?}",
            proc_state(pgid)
        );
        clean_up(pgid, &mut child);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_egress_revoke_leaves_the_process_running() {
        let (mut child, pgid) = spawn_sleep();
        assert!(wait_for(SETTLE, || { proc_state(pgid) != Some('T') }));
        let error = freeze(
            pgid,
            None,
            &mut Recording {
                calls: 0,
                fail: true,
            },
        )
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
        assert!(
            error.to_string().contains("egress revoke"),
            "the error does not name the step: {error}"
        );
        assert_ne!(
            proc_state(pgid),
            Some('T'),
            "the process stopped although the revoke failed"
        );
        clean_up(pgid, &mut child);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_cgroup_file_gets_one_and_a_thaw_sets_it_back_to_zero() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(CGROUP_FREEZE_FILE);
        std::fs::write(&file, "0").unwrap();
        let (mut child, pgid) = spawn_sleep();
        freeze(pgid, Some(dir.path()), &mut Recording::default()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1");
        let freeze = Freeze::new(pgid, Some(dir.path()), "test");
        assert!(freeze.thaw().unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "0");
        resume(pgid).unwrap();
        clean_up(pgid, &mut child);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_cgroup_file_still_freezes_the_group() {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, pgid) = spawn_sleep();
        let report = freeze(pgid, Some(dir.path()), &mut Recording::default()).unwrap();
        assert!(!dir.path().join(CGROUP_FREEZE_FILE).exists());
        // A group that cannot run is what the freeze claims, and a task in an uninterruptible wait
        // counts: its stop is pending and it executes nothing until its call returns (§7.49.232).
        let frozen = wait_for(SETTLE, || {
            members(pgid).iter().all(|(_, state)| !can_run(*state))
        });
        assert!(
            frozen,
            // A timeout here has two causes that need telling apart: the stop never happened, or
            // the process is in a state the kernel will not report as a stop. The state and the
            // report say which, so the next occurrence of this is diagnosable rather than a
            // mystery that a rerun hides.
            "the group could still run after the freeze: report frozen {} over {} process(es), \
             states {:?}",
            report.frozen,
            report.live_processes,
            members(pgid)
        );
        resume(pgid).unwrap();
        clean_up(pgid, &mut child);
    }

    #[test]
    fn an_unknown_process_group_names_the_stop_step() {
        // A reaped child frees its identifier, so no group holds it.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pgid = child.id();
        child.wait().unwrap();
        let mut egress = Recording::default();
        let error = freeze(pgid, None, &mut egress).unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert!(
            error.to_string().contains("stop"),
            "the error does not name the step: {error}"
        );
        assert_eq!(egress.calls, 1, "the revoke runs before the stop");
    }
}
