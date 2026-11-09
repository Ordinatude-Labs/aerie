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
//!
//! A job can ask for an egress allowlist. The wrapper then runs a constant
//! script that applies the nftables rules to the new namespace before it `exec`s
//! the job. The job does not start when the rules cannot be applied.

// The module lives here because this file owns the wiring. The file is

use std::sync::OnceLock;

use aerie_core::{AerieError, Result};
use aerie_policy::NetworkPolicy;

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

/// The fixed script that applies the ruleset and then replaces itself with the
/// job.
///
/// The script is a constant. The ruleset path and the job vector arrive as
/// positional parameters, so the shell never parses a caller value as syntax.
/// No string is built from user input, so a shell cannot be injected.
const APPLY_SCRIPT: &str =
    r#"nft -f "$1"; status=$?; rm -f "$1"; [ "$status" -eq 0 ] || exit 1; shift; exec "$@""#;

/// Returns the wrapper for a namespace with loopback only.
fn namespace_launch(argv: &[String]) -> Vec<String> {
    let mut wrapped: Vec<String> = Vec::with_capacity(argv.len() + wrapper_args().len() + 2);
    wrapped.push("unshare".to_owned());
    wrapped.extend(wrapper_args().iter().map(|arg| (*arg).to_owned()));
    wrapped.push("--".to_owned());
    wrapped.extend_from_slice(argv);
    wrapped
}

/// Returns the wrapper that applies the ruleset before it starts the job.
///
/// The shell reads the ruleset path from `$1` and the job from `"$@"` after one
/// shift. The path comes from [`crate::nft::prepare`], and no argument becomes part of
/// the script text.
fn allowlist_launch(argv: &[String], ruleset: &str) -> Vec<String> {
    let mut wrapped: Vec<String> = Vec::with_capacity(argv.len() + wrapper_args().len() + 6);
    wrapped.push("unshare".to_owned());
    wrapped.extend(wrapper_args().iter().map(|arg| (*arg).to_owned()));
    wrapped.push("--".to_owned());
    wrapped.push("sh".to_owned());
    wrapped.push("-c".to_owned());
    wrapped.push(APPLY_SCRIPT.to_owned());
    // `$0` for the shell, then the ruleset path, then the job vector.
    wrapped.push("aerie-egress".to_owned());
    wrapped.push(ruleset.to_owned());
    wrapped.extend_from_slice(argv);
    wrapped
}

/// Wraps an argument vector for a namespace with loopback only.
///
/// This is the form for a policy that needs no destination. Use
/// [`wrap_policy`] when the job asks for an allowlist.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when isolation is required and the probe
/// says it is not there.
// The runner calls `wrap_policy` directly, so only the unit tests use this form.
#[cfg(test)]
pub fn wrap(mode: EgressMode, argv: &[String]) -> Result<Vec<String>> {
    wrap_policy(mode, NetworkPolicy::None, None, argv)
}

/// Wraps an argument vector for the network policy of the job.
///
/// When the policy is [`NetworkPolicy::Allowlist`], the namespace runs a
/// constant shell script that applies the nftables ruleset and then `exec`s the
/// job. The script is not built from a caller value, so no shell injection is
/// possible. The job does not start when `nft` is missing, when the ruleset is
/// refused, or when the approval holds no usable allowlist.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when isolation is required and the probe
/// says it is not there, when an allowlist is required but missing or empty, or
/// when the policy cannot be provided. Returns [`AerieError::Config`] when
/// `nft` is missing or the ruleset file cannot be written.
pub fn wrap_policy(
    mode: EgressMode,
    policy: NetworkPolicy,
    allowlist: Option<&crate::nft::Allowlist>,
    argv: &[String],
) -> Result<Vec<String>> {
    match mode {
        EgressMode::Off => {
            // Nothing is narrowed and nothing is added: the job runs with whatever the agent's own
            // process has. `Full` is the operator's own egress by definition, so a job that asked for
            // it gets exactly what the agent has and no more.
            if matches!(policy, NetworkPolicy::None | NetworkPolicy::Full) {
                return Ok(argv.to_vec());
            }
            Err(AerieError::PolicyDenied(format!(
                "the {policy:?} network policy needs a network namespace, and egress is off"
            )))
        }
        EgressMode::Netns => {
            if policy == NetworkPolicy::Hub {
                return Err(AerieError::PolicyDenied(
                    "hub egress is not available yet, so the job does not run".to_owned(),
                ));
            }
            let allowlist = match policy {
                NetworkPolicy::Allowlist => {
                    let allowlist = allowlist.ok_or_else(|| {
                        AerieError::PolicyDenied(
                            "the job asked for an egress allowlist but the approval holds no list, so it does not run"
                                .to_owned(),
                        )
                    })?;
                    if allowlist.is_empty() {
                        return Err(AerieError::PolicyDenied(
                            "the job asked for an empty egress allowlist, so it does not run"
                                .to_owned(),
                        ));
                    }
                    Some(allowlist)
                }
                _ => None,
            };
            let probe = probe();
            if !probe.isolated {
                return Err(AerieError::PolicyDenied(format!(
                    "this machine cannot isolate a job from the network ({}); set egress to off to accept that",
                    probe.reason
                )));
            }
            match allowlist {
                Some(allowlist) => {
                    crate::nft::ensure_available()?;
                    let ruleset = crate::nft::prepare(allowlist)?;
                    Ok(allowlist_launch(argv, &ruleset.to_string_lossy()))
                }
                None => Ok(namespace_launch(argv)),
            }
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

    fn allowlist() -> crate::nft::Allowlist {
        crate::nft::Allowlist {
            addresses: vec!["192.0.2.10".parse().unwrap()],
            ports: vec![443],
        }
    }

    #[test]
    fn an_allowlist_without_a_list_is_denied() {
        let error = wrap_policy(
            EgressMode::Netns,
            NetworkPolicy::Allowlist,
            None,
            &argv(&["uname", "-a"]),
        )
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
    }

    #[test]
    fn an_empty_allowlist_is_denied() {
        let error = wrap_policy(
            EgressMode::Netns,
            NetworkPolicy::Allowlist,
            Some(&crate::nft::Allowlist::default()),
            &argv(&["uname", "-a"]),
        )
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
    }

    #[test]
    fn an_allowlist_needs_a_namespace() {
        let error = wrap_policy(
            EgressMode::Off,
            NetworkPolicy::Allowlist,
            Some(&allowlist()),
            &argv(&["uname", "-a"]),
        )
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
    }

    #[test]
    fn hub_egress_is_refused_until_it_is_implemented() {
        let error = wrap_policy(
            EgressMode::Netns,
            NetworkPolicy::Hub,
            None,
            &argv(&["uname", "-a"]),
        )
        .unwrap_err();
        assert_eq!(error.code(), "policy_denied");
    }

    #[test]
    fn the_allowlist_wrapper_keeps_the_job_vector_whole() {
        let original = argv(&["curl", "https://example.invalid"]);
        let wrapped = allowlist_launch(&original, "/run/aerie-egress-1.nft");
        assert_eq!(wrapped[0], "unshare");
        assert!(wrapped.contains(&"--".to_owned()));
        let script = wrapped
            .iter()
            .position(|part| part == APPLY_SCRIPT)
            .unwrap();
        assert_eq!(wrapped[script - 1], "-c");
        assert_eq!(wrapped[script - 2], "sh");
        assert_eq!(wrapped[script + 1], "aerie-egress");
        assert_eq!(wrapped[script + 2], "/run/aerie-egress-1.nft");
        assert_eq!(&wrapped[script + 3..], original.as_slice());
    }

    #[test]
    fn the_script_is_constant_and_holds_no_argument() {
        assert!(APPLY_SCRIPT.contains(r#"nft -f "$1""#));
        assert!(APPLY_SCRIPT.contains("exec \"$@\""));
        assert!(APPLY_SCRIPT.contains("exit 1"));
        assert!(!APPLY_SCRIPT.contains("uname"));
        assert!(!APPLY_SCRIPT.contains("curl"));
    }
}
