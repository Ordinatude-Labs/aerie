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
/// On a Linux host with `setpriv` the kernel gets `no_new_privs` for the whole
/// job tree, so every rule in [`Rules`] that this build implements is enforced.
/// Without `setpriv` the limits are the only control, and the reason names the
/// missing tool. Another platform has no part of this control.
#[must_use]
pub fn enforcement() -> Enforcement {
    #[cfg(target_os = "linux")]
    {
        if setpriv_available() {
            Enforcement::Full
        } else {
            Enforcement::Partial(
                "rlimits only; setpriv is not installed, so no_new_privs is absent, and Landlock and seccomp are not in this build",
            )
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Enforcement::None("rlimits, no_new_privs, Landlock, and seccomp are Linux features")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
