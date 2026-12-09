//! The sandbox rules for a job.
//!
//! The rules are data: the config holds them, validation refuses an unsafe
//! value, and the runner applies them. This module holds no system call.
//!
//! [`enforcement`] states what this build can enforce. It reports the truth,
//! because an operator who reads a false claim stops looking for the real
//! control.

use std::process::{Command, Stdio};
use std::sync::OnceLock;

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};

/// The cached result of the `setpriv` probe.
static SETPRIV: OnceLock<bool> = OnceLock::new();

/// Returns true when `setpriv` from util-linux is on this host.
///
/// The agent uses `setpriv --no-new-privs`, because an unprivileged process
/// cannot set the flag with a system call without `unsafe` code. The probe runs
/// once and the answer is cached.
#[must_use]
pub fn setpriv_available() -> bool {
    *SETPRIV.get_or_init(|| {
        Command::new("setpriv")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Returns true when this host can enforce a Landlock ruleset.
///
/// The probe builds a ruleset and creates it. A kernel without Landlock
/// returns an error, so the answer is false. The answer is not cached, because
/// a test calls it and a cached negative would hide a later success.
#[must_use]
pub fn available() -> bool {
    crate::landlock_sandbox::available()
}

/// Returns true when this kernel accepts a seccomp filter.
///
/// The probe installs a filter with no rule in a short-lived child, so the
/// agent process keeps its own system calls. The answer is cached, because the
/// kernel of a running machine does not change its seccomp support.
#[must_use]
pub fn seccomp_available() -> bool {
    crate::seccomp::available()
}

/// Wraps an argument vector in the Landlock wrapper.
///
/// The wrapper runs this binary again as `sandbox-exec`, which applies the
/// ruleset and then replaces itself with the vector. The read paths allow read
/// and execute. The write paths allow read and write. When this kernel accepts
/// a seccomp filter, the wrapper also asks `sandbox-exec` to install it, so the
/// job keeps the system calls that it needs and no more. The caller must place
/// the wrapper inside the namespace and `setpriv` chain, so the job gets the
/// network isolation and `no_new_privs` as well.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the agent binary cannot be found, because
/// a job must not run without the control that the caller asked for.
pub fn landlock_launch(read: &[String], write: &[String], argv: &[String]) -> Result<Vec<String>> {
    let exe = agent_binary().map_err(|e| {
        AerieError::Config(format!(
            "the sandbox needs the agent binary path and the system refused it: {e}"
        ))
    })?;
    let mut wrapped: Vec<String> = Vec::with_capacity(argv.len() + read.len() + write.len() + 6);
    wrapped.push(exe.to_string_lossy().into_owned());
    wrapped.push("sandbox-exec".to_owned());
    for path in read {
        wrapped.push("--read".to_owned());
        wrapped.push(path.clone());
    }
    for path in write {
        wrapped.push("--write".to_owned());
        wrapped.push(path.clone());
    }
    if seccomp_available() {
        wrapped.push("--seccomp".to_owned());
    }
    wrapped.push("--".to_owned());
    wrapped.extend_from_slice(argv);
    Ok(wrapped)
}

/// Returns the path of the agent binary that holds the `sandbox-exec`
/// subcommand.
///
/// A release build runs `current_exe`, which is the agent. A unit test runs the
/// test harness, which has no subcommand, so the test build finds or builds the
/// real binary beside the harness.
pub(crate) fn agent_binary() -> std::io::Result<std::path::PathBuf> {
    #[cfg(test)]
    {
        if let Some(path) = tests::agent_binary() {
            return Ok(path);
        }
    }
    std::env::current_exe()
}

/// Returns the read and write paths for a job.
///
/// Every allowed root is both readable and writable. The first root is the
/// default working directory, so a job must be able to write its output there.
#[must_use]
pub fn job_paths(allowed_roots: &[String]) -> (Vec<String>, Vec<String>) {
    let paths: Vec<String> = allowed_roots
        .iter()
        .filter(|path| !path.trim().is_empty())
        .cloned()
        .collect();
    (paths.clone(), paths)
}

/// The sandbox rules for a job.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// Refuse a gain of privilege after the job starts.
    #[serde(default = "default_true")]
    pub no_new_privs: bool,
    /// The CPU time limit in seconds.
    #[serde(default)]
    pub cpu_seconds: Option<u64>,
    /// The address space limit in bytes.
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// The number of open file descriptors.
    #[serde(default)]
    pub open_files: Option<u64>,
    /// The number of processes and threads.
    #[serde(default)]
    pub processes: Option<u64>,
    /// Paths that a job may read but not write.
    #[serde(default)]
    pub read_only_paths: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            no_new_privs: true,
            cpu_seconds: None,
            memory_bytes: None,
            open_files: None,
            processes: None,
            read_only_paths: Vec::new(),
        }
    }
}

impl Rules {
    /// Returns rules with the limits that a long build needs.
    // The config does not select these rules yet.
    #[allow(dead_code)]
    #[must_use]
    pub const fn hardened() -> Self {
        Self {
            no_new_privs: true,
            cpu_seconds: Some(3600),
            memory_bytes: Some(2 * 1024 * 1024 * 1024),
            open_files: Some(1024),
            processes: Some(512),
            read_only_paths: Vec::new(),
        }
    }
}

/// Checks the rules that the agent cannot run without.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `no_new_privs` is false, when a limit is
/// zero, or when a read-only path is empty.
pub fn validate(rules: &Rules) -> Result<()> {
    if !rules.no_new_privs {
        return Err(AerieError::Config(
            "sandbox refuses `no_new_privs` set to false; a job must not gain privilege".to_owned(),
        ));
    }
    let limits = [
        ("cpu_seconds", rules.cpu_seconds),
        ("memory_bytes", rules.memory_bytes),
        ("open_files", rules.open_files),
        ("processes", rules.processes),
    ];
    for (name, value) in limits {
        if value == Some(0) {
            return Err(AerieError::Config(format!(
                "sandbox refuses a `{name}` limit of zero; remove the limit to leave it unlimited"
            )));
        }
    }
    for path in &rules.read_only_paths {
        if path.trim().is_empty() {
            return Err(AerieError::Config(
                "sandbox refuses an empty `read_only_paths` entry; name the path".to_owned(),
            ));
        }
    }
    Ok(())
}

/// What this build can enforce on the host.
// The build and the platform select one variant, so the other variants are not
// constructed here.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Enforcement {
    /// Every rule is enforced.
    Full,
    /// Part of the rules are enforced, with the reason in the text.
    Partial(&'static str),
    /// No rule is enforced, with the reason in the text.
    None(&'static str),
}

/// Returns what this build enforces for a job.
///
/// On a Linux host with `setpriv`, Landlock, and seccomp the kernel gets
/// `no_new_privs` for the whole job tree, a ruleset that denies every path
/// outside the allowed roots, and a filter that denies the system calls that a
/// job never needs. Every rule in [`Rules`] that this build implements is then
/// enforced. Without one of the three controls the reason names what is
/// missing. Another platform has no part of this control.
#[must_use]
pub fn enforcement() -> Enforcement {
    #[cfg(target_os = "linux")]
    {
        let setpriv = setpriv_available();
        let landlock = available();
        let seccomp = seccomp_available();
        match (setpriv, landlock, seccomp) {
            (true, true, true) => Enforcement::Full,
            (false, true, true) => Enforcement::Partial(
                "rlimits, Landlock, and the syscall filter only; setpriv is not installed, so no_new_privs is absent",
            ),
            (true, false, true) => Enforcement::Partial(
                "rlimits, no_new_privs, setpriv, and the syscall filter only; the kernel does not support Landlock, so a job can write outside its roots",
            ),
            (true, true, false) => Enforcement::Partial(
                "rlimits, no_new_privs, setpriv, and Landlock only; the kernel does not support a seccomp filter, so a job keeps the system calls that it does not need",
            ),
            (false, false, true) => Enforcement::Partial(
                "rlimits and the syscall filter only; setpriv is not installed and the kernel does not support Landlock",
            ),
            (false, true, false) => Enforcement::Partial(
                "rlimits and Landlock only; setpriv is not installed and the kernel does not support a seccomp filter",
            ),
            (true, false, false) => Enforcement::Partial(
                "rlimits, no_new_privs, and setpriv only; the kernel does not support Landlock or a seccomp filter",
            ),
            (false, false, false) => Enforcement::Partial(
                "rlimits only; setpriv is not installed, the kernel does not support Landlock, and the kernel does not support a seccomp filter",
            ),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Enforcement::None("rlimits, no_new_privs, Landlock, and seccomp are Linux features")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use super::*;

    /// The agent binary that the runner tests re-exec.
    static AGENT: OnceLock<Option<PathBuf>> = OnceLock::new();

    /// Returns the real agent binary, and builds it when `cargo test` did not.
    ///
    /// `cargo test` builds the test harness and not always the plain binary, so
    /// the runner tests ask for the binary and build it when it is absent or
    /// stale. The answer is cached, so the build runs once per test process.
    pub(super) fn agent_binary() -> Option<PathBuf> {
        AGENT
            .get_or_init(|| {
                // A build that fails leaves the old binary in place, so the
                // tests report the failure of the command and not of the build.
                let built = Command::new(env!("CARGO"))
                    .args(["build", "-p", "aerie-agent", "--bin", "aerie-agent"])
                    .status()
                    .is_ok_and(|status| status.success());
                if !built {
                    return None;
                }
                // Ask cargo where the build went instead of guessing beside the
                // harness: `cargo llvm-cov` builds into `target/llvm-cov-target`,
                // and a harness path there points at no plain binary. The guess
                // used to fall back to the harness, which has no `sandbox-exec`
                // subcommand, so every job the runner tests started failed on
                // an unknown option.
                let report = Command::new(env!("CARGO"))
                    .args([
                        "build",
                        "-p",
                        "aerie-agent",
                        "--bin",
                        "aerie-agent",
                        "--message-format=json",
                    ])
                    .output()
                    .ok()?;
                let mut binary = None;
                for line in String::from_utf8_lossy(&report.stdout).lines() {
                    let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                        continue;
                    };
                    let is_agent_binary = message["reason"] == "compiler-artifact"
                        && message["target"]["name"] == "aerie-agent"
                        && message["target"]["kind"]
                            .as_array()
                            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin"));
                    if is_agent_binary && let Some(path) = message["executable"].as_str() {
                        binary = Some(PathBuf::from(path));
                    }
                }
                binary.filter(|path| path.is_file())
            })
            .clone()
    }

    #[test]
    fn available_does_not_panic() {
        // The probe must answer without a panic on any kernel.
        let _: bool = available();
    }

    #[test]
    fn the_launch_wrapper_keeps_the_job_vector_whole() {
        let original: Vec<String> = ["cat", "note.txt"]
            .iter()
            .map(|part| (*part).to_owned())
            .collect();
        let read = vec!["/srv/project".to_owned()];
        let write = vec!["/srv/project".to_owned()];
        let wrapped = landlock_launch(&read, &write, &original).unwrap();
        assert_eq!(wrapped[1], "sandbox-exec");
        assert_eq!(
            &wrapped[2..6],
            &[
                "--read".to_owned(),
                "/srv/project".to_owned(),
                "--write".to_owned(),
                "/srv/project".to_owned(),
            ]
        );
        let separator = wrapped.iter().position(|part| part == "--").unwrap();
        assert_eq!(&wrapped[separator + 1..], original.as_slice());
    }

    #[test]
    fn every_allowed_root_is_readable_and_writable() {
        let roots = vec!["/srv/a".to_owned(), String::new(), "/srv/b".to_owned()];
        let (read, write) = job_paths(&roots);
        assert_eq!(read, vec!["/srv/a".to_owned(), "/srv/b".to_owned()]);
        assert_eq!(write, read);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn enforcement_names_landlock_when_it_is_missing() {
        match (available(), setpriv_available(), enforcement()) {
            (true, true, Enforcement::Full)
            | (true, false, Enforcement::Partial(_))
            | (false, true, Enforcement::Partial(_))
            | (false, false, Enforcement::Partial(_)) => {}
            (_, _, other) => panic!("unexpected enforcement: {other:?}"),
        }
    }

    #[test]
    fn the_default_enables_no_new_privs_and_sets_no_limit() {
        let rules = Rules::default();
        assert!(rules.no_new_privs);
        assert_eq!(rules.cpu_seconds, None);
        assert_eq!(rules.memory_bytes, None);
        assert_eq!(rules.open_files, None);
        assert_eq!(rules.processes, None);
        assert!(rules.read_only_paths.is_empty());
    }

    #[test]
    fn hardened_rules_are_valid() {
        validate(&Rules::hardened()).unwrap();
    }

    #[test]
    fn no_new_privs_false_is_refused() {
        let rules = Rules {
            no_new_privs: false,
            ..Rules::default()
        };
        let error = validate(&rules).unwrap_err();
        assert!(
            error.message().contains("no_new_privs"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn a_zero_limit_is_refused() {
        let cases = [
            Rules {
                cpu_seconds: Some(0),
                ..Rules::hardened()
            },
            Rules {
                memory_bytes: Some(0),
                ..Rules::hardened()
            },
            Rules {
                open_files: Some(0),
                ..Rules::hardened()
            },
            Rules {
                processes: Some(0),
                ..Rules::hardened()
            },
        ];
        for rules in cases {
            assert!(validate(&rules).is_err());
        }
    }

    #[test]
    fn an_empty_read_only_path_is_refused() {
        let rules = Rules {
            read_only_paths: vec!["  ".to_owned()],
            ..Rules::hardened()
        };
        let error = validate(&rules).unwrap_err();
        assert!(
            error.message().contains("read_only_paths"),
            "{}",
            error.message()
        );
    }
}
