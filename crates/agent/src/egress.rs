//! Egress isolation for a job.
//!
//! A job runs inside a network namespace that holds only a loopback interface, so
//! a command cannot open a connection even when the machine has one. The wrapper
//! is `unshare`:
//!
//! - as a normal user, `unshare --net --map-root-user --`;
//! - as root, `unshare --net --`.
//!
//! The user-namespace form is what a desktop install uses. It maps root inside
//! to the calling user outside, so file permissions are unchanged and no
//! privilege is gained.
//!
//! Two rules make this a control rather than a suggestion:
//!
//! - The classifier sees the real argument vector, never the wrapper, so a job
//!   cannot hide behind `unshare`.
//! - When the mode is `netns` and the probe fails, the job is refused. A machine
//!   without user namespaces runs nothing rather than running with egress.
//!
//! The probe re-execs this binary inside the namespace and tries a TCP connect.
//! A connect that fails means the namespace works. A connect that succeeds means
//! the isolation is not there, whatever `unshare` reported.

use std::sync::OnceLock;

use aerie_core::{AerieError, Result};

/// How a job is isolated from the network.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressMode {
    /// Run every job in a network namespace with loopback only.
    #[default]
    Netns,
    /// Run with the machine's network. Development only, and refused in a
    /// profile that requires isolation.
    Off,
}

impl EgressMode {
    /// Returns the config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Netns => "netns",
            Self::Off => "off",
        }
    }
}

/// The result of the egress probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Probe {
    /// True when a job in the namespace cannot reach the network.
    pub isolated: bool,
    /// A short reason for the log. It never holds a path from the host.
    pub reason: String,
}

/// Returns the probe result, running it once per process.
#[must_use]
pub fn probe() -> &'static Probe {
    static PROBE: OnceLock<Probe> = OnceLock::new();
    PROBE.get_or_init(run_probe)
}

fn run_probe() -> Probe {
    if !cfg!(target_os = "linux") {
        return Probe {
            isolated: false,
            reason: "network namespaces are a Linux feature".to_owned(),
        };
    }
    let Ok(exe) = std::env::current_exe() else {
        return Probe {
            isolated: false,
            reason: "cannot find the agent binary".to_owned(),
        };
    };
    let mut command = std::process::Command::new("unshare");
    command
        .args(wrapper_args())
        .arg("--")
        .arg(exe)
        .arg("egress-probe");
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    match command.status() {
        Ok(status) if status.success() => Probe {
            isolated: true,
            reason: "a job in the namespace cannot reach the network".to_owned(),
        },
        Ok(status) => Probe {
            isolated: false,
            reason: format!("the probe exited with {status}"),
        },
        Err(error) => Probe {
            isolated: false,
            reason: format!("cannot run unshare: {error}"),
        },
    }
}

/// Returns the arguments that `unshare` needs before the command.
#[must_use]
pub fn wrapper_args() -> &'static [&'static str] {
    if is_root() {
        &["--net"]
    } else {
        &["--net", "--map-root-user"]
    }
}

#[cfg(unix)]
fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

/// Wraps an argument vector for the namespace.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when isolation is required and the probe
/// says it is not there. This is the fail-closed rule.
pub fn wrap(mode: EgressMode, argv: &[String]) -> Result<Vec<String>> {
    match mode {
        EgressMode::Off => Ok(argv.to_vec()),
        EgressMode::Netns => {
            let probe = probe();
            if !probe.isolated {
                return Err(AerieError::PolicyDenied(format!(
                    "this machine cannot isolate a job from the network ({}); set egress to off to accept that",
                    probe.reason
                )));
            }
            let mut wrapped: Vec<String> =
                Vec::with_capacity(argv.len() + wrapper_args().len() + 2);
            wrapped.push("unshare".to_owned());
            wrapped.extend(wrapper_args().iter().map(|arg| (*arg).to_owned()));
            wrapped.push("--".to_owned());
            wrapped.extend_from_slice(argv);
            Ok(wrapped)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn the_default_is_isolation() {
        assert_eq!(EgressMode::default(), EgressMode::Netns);
    }

    #[test]
    fn off_leaves_the_vector_alone() {
        let original = argv(&["uname", "-a"]);
        assert_eq!(wrap(EgressMode::Off, &original).unwrap(), original);
    }

    #[test]
    fn the_wrapper_keeps_the_original_vector_whole() {
        let original = argv(&["uname", "-a"]);
        match wrap(EgressMode::Netns, &original) {
            Ok(wrapped) => {
                assert_eq!(wrapped[0], "unshare");
                assert_eq!(wrapped.last().map(String::as_str), Some("-a"));
                assert!(wrapped.contains(&"--".to_owned()));
                let position = wrapped.iter().position(|part| part == "--").unwrap();
                assert_eq!(&wrapped[position + 1..], original.as_slice());
            }
            Err(error) => {
                // A machine without user namespaces must refuse, not run.
                assert_eq!(error.code(), "policy_denied");
            }
        }
    }

    #[test]
    fn the_runner_and_the_probe_share_one_wrapper() {
        let args = wrapper_args();
        assert_eq!(args.first(), Some(&"--net"));
        if is_root() {
            assert_eq!(args.len(), 1, "root needs no user namespace");
        } else {
            assert_eq!(args.len(), 2, "a user needs a user namespace to map root");
            assert_eq!(args.last(), Some(&"--map-root-user"));
        }
    }

    #[test]
    fn the_probe_reports_a_reason() {
        let probe = probe();
        assert!(!probe.reason.is_empty());
    }
}
