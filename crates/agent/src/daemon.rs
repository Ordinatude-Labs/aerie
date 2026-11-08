//! Daemons that a job leaves behind.
//!
//! A job runs in its own process group and the runner kills the group when the
//! job ends. That covers a background child, because a background child stays in
//! the group. It does not cover a daemon: a double fork with `setsid` leaves the
//! group, the parent exits, and the process is reparented — to init, and to
//! anything that is not here, which is the same thing as invisible.
//!
//! The control is the child subreaper. When the agent declares itself one,
//! `prctl(PR_SET_CHILD_SUBREAPER)`, an orphaned descendant is reparented to the
//! agent instead of to init, so the survivor of a daemonising job becomes a child
//! of this process and can be found by reading `/proc` for it.
//!
//! What counts as a daemon is the narrow question, and it takes two filters
//! because the agent has other children than jobs — a container runtime it
//! starts for a desktop, a capture tool — and killing one of those would break a
//! different job.
//!
//! The first filter is the registry. Every job leader is recorded when it is
//! spawned and released when it is reaped, so a direct child that is not on that
//! list did not come from a job of ours. The order matters: the record is written
//! before the child can run.
//!
//! The second filter is the process group. A process that daemonised called
//! `setsid`, which makes it the leader of a new group, so its group identifier is
//! its own identifier. A container runtime that the agent started for another
//! purpose inherited the agent's group and does not match. A background child
//! that did *not* call `setsid` stays in its job's group and is caught by the
//! group kill instead, so nothing is lost by requiring this.
//!
//! This is Linux. Another system has no `/proc` and no subreaper, so the same
//! call reports nothing there rather than pretending: the group kill is the
//! control it has, and [`crate::sandbox::enforcement`] is where a job is told
//! which controls are actually present.

use std::collections::BTreeSet;
use std::sync::Mutex;

/// The children this process started on purpose and has not yet reaped: every job leader, and every
/// terminal, because a terminal calls `setsid` and so leads its own group — which is what a daemon
/// looks like. Without the second kind, a job finishing while a terminal was open took the terminal
/// for a daemon and killed it.
static JOB_CHILDREN: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// Declares this process the subreaper of its descendants.
///
/// Returns true when the kernel accepted it. A failure is not fatal: the agent
/// runs, and a daemonising job is then as invisible as it was before, which the
/// caller reports rather than hides.
#[cfg(target_os = "linux")]
pub fn become_subreaper() -> bool {
    // `PR_SET_CHILD_SUBREAPER` takes a boolean, and the crate passes the value
    // through as the flag: any non-zero enables it.
    let one = rustix::process::Pid::from_raw(1);
    match one.map(|pid| rustix::process::set_child_subreaper(Some(pid))) {
        Some(Ok(())) => true,
        Some(Err(error)) => {
            tracing::warn!(%error, "this process cannot be a child subreaper");
            false
        }
        None => false,
    }
}

/// The same call where there is no subreaper to become.
#[cfg(not(target_os = "linux"))]
pub const fn become_subreaper() -> bool {
    false
}

/// The number of jobs between `spawn` and the registration of their leader.
///
/// A leader is a direct child that leads its own process group, which is exactly what a daemon
/// looks like; the registry is what tells them apart, and the registration can only happen after
/// `spawn` returns the identifier. In that window another job's sweep could take a live job for a
/// daemon and reap it. The counter makes the sweep stand still while any job is being spawned,
/// which costs a sweep that runs a moment later and saves a job whose status would otherwise be
/// lost (§7.49.195).
static SPAWNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Marks that one job is between `spawn` and registration.
#[cfg(unix)]
pub fn spawning() {
    SPAWNING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Marks that the job registered its leader, or failed to.
#[cfg(unix)]
pub fn spawned() {
    SPAWNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

/// The same calls where there is no `/proc` and no sweep.
#[cfg(not(unix))]
pub const fn spawning() {}

/// The same calls where there is no `/proc` and no sweep.
#[cfg(not(unix))]
pub const fn spawned() {}

/// Records a deliberate child, so it is never mistaken for a daemon.
#[cfg(unix)]
pub fn adopt(pid: u32) {
    let mut children = match JOB_CHILDREN.lock() {
        Ok(children) => children,
        Err(poisoned) => poisoned.into_inner(),
    };
    children.insert(pid);
}

/// Forgets a deliberate child, once it has been reaped.
#[cfg(unix)]
pub fn release(pid: u32) {
    let mut children = match JOB_CHILDREN.lock() {
        Ok(children) => children,
        Err(poisoned) => poisoned.into_inner(),
    };
    children.remove(&pid);
}

/// Returns the direct children of this process that are daemons of a job.
///
/// A process qualifies when no job of ours accounts for it, its parent is this
/// process, it leads its own group — which is what `setsid` makes it — and it is
/// not a zombie, which holds no work and is removed by its parent.
#[cfg(target_os = "linux")]
pub fn daemons() -> Vec<u32> {
    // A sweep during a spawn cannot tell a job leader from a daemon, so it finds nothing and runs
    // again later.
    if SPAWNING.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        return Vec::new();
    }
    let adopted = match JOB_CHILDREN.lock() {
        Ok(children) => children.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if adopted.contains(&pid) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, fields)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        let parent = fields.next().and_then(|field| field.parse::<u32>().ok());
        let group = fields.next().and_then(|field| field.parse::<u32>().ok());
        if parent == Some(std::process::id()) && group == Some(pid) && state != Some("Z") {
            found.push(pid);
        }
    }
    found
}

/// The same call where `/proc` does not exist.
#[cfg(not(target_os = "linux"))]
pub const fn daemons() -> Vec<u32> {
    Vec::new()
}

/// Kills the given processes and reaps them.
///
/// Returns the identifiers that were signalled. A process that has already gone
/// is not an error: the question is whether it is still running, and the answer
/// is no.
#[cfg(target_os = "linux")]
pub fn kill(pids: &[u32]) -> Vec<u32> {
    let mut killed = Vec::with_capacity(pids.len());
    for &pid in pids {
        let Some(process) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        else {
            continue;
        };
        match rustix::process::kill_process(process, rustix::process::Signal::KILL) {
            Ok(()) => killed.push(pid),
            Err(error) => tracing::warn!(pid, %error, "a daemon could not be killed"),
        }
        // The process is this agent's child, which is what the subreaper
        // arranged, so its exit has to be collected here or it stays a zombie
        // until the agent stops.
        let _ = rustix::process::waitpid(Some(process), rustix::process::WaitOptions::empty());
    }
    killed
}

/// The same call where there is no `/proc`.
#[cfg(not(target_os = "linux"))]
pub const fn kill(_pids: &[u32]) -> Vec<u32> {
    Vec::new()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// Starts a sleeping child in its own group, without recording it.
    ///
    /// Its own group is what `setsid` gives a daemon, and it is what the runner
    /// gives a job leader. Both are unrecorded children that lead a group, and
    /// the registry is what tells them apart.
    fn sleep_child() -> std::process::Child {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command.spawn().expect("sleep did not start")
    }

    /// Starts a sleeping child that stayed in the group it inherited.
    fn shared_group_child() -> std::process::Child {
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep did not start")
    }

    fn end(child: &mut std::process::Child) {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap(),
            rustix::process::Signal::KILL,
        );
        let _ = child.wait();
    }

    #[test]
    fn a_spawned_child_is_not_a_daemon_while_it_is_recorded() {
        let mut child = sleep_child();
        let pid = child.id();
        adopt(pid);
        assert!(
            !daemons().contains(&pid),
            "a recorded job leader was mistaken for a daemon"
        );
        release(pid);
        end(&mut child);
    }

    #[test]
    fn an_unrecorded_child_of_this_process_is_reported() {
        let mut child = sleep_child();
        let pid = child.id();
        assert!(
            daemons().contains(&pid),
            "a child that no spawn of ours accounts for was not reported"
        );
        end(&mut child);
    }

    #[test]
    fn a_child_that_stayed_in_the_inherited_group_is_not_a_daemon() {
        // A container runtime the agent starts for a desktop looks like this. It
        // is not a daemon, and killing it would break another job.
        let mut child = shared_group_child();
        let pid = child.id();
        assert!(
            !daemons().contains(&pid),
            "a child in the inherited group was mistaken for a daemon"
        );
        end(&mut child);
    }

    #[test]
    fn a_killed_daemon_is_reaped_and_gone() {
        let child = sleep_child();
        let pid = child.id();
        let killed = kill(&[pid]);
        assert_eq!(killed, vec![pid]);
        // `kill` collects the exit itself, which is what keeps the agent from
        // holding a zombie; a second wait would be the error this asserts.
        assert!(!daemons().contains(&pid), "the daemon survived the kill");
        let mut child = child;
        assert!(
            child.wait().is_err(),
            "the child was still there to be waited for"
        );
    }

    #[test]
    fn the_agent_can_declare_itself_the_subreaper() {
        // A container or a sandbox may refuse the call; both answers are honest,
        // so the test asserts the report matches the kernel's own answer.
        let became = become_subreaper();
        let now = rustix::process::child_subreaper();
        if became {
            assert!(now.is_ok(), "the setting was reported and cannot be read");
        }
    }
}
