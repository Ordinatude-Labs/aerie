//! The checks that run before anything changes.
//!
//! A preflight check is cheap, read only, and reports one of three states. The
//! installer refuses to continue on a failure, warns on a warning, and prints
//! every result so an operator can see what the installer saw.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The result of one check.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The check passed.
    Pass,
    /// The check passed, but the result deserves attention.
    Warn,
    /// The check failed, and the installer must stop.
    Fail,
}

impl State {
    /// Returns the name that the output uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

/// One check and its result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// A short name, for the log and the UI.
    pub name: String,
    /// The result.
    pub state: State,
    /// What the check found, in one line. It holds no secret and no path from
    /// another user's home directory.
    pub detail: String,
}

impl Check {
    fn new(name: &str, state: State, detail: &str) -> Self {
        Self {
            name: name.to_owned(),
            state,
            detail: detail.to_owned(),
        }
    }
}

/// Returns true when any check failed.
#[must_use]
pub fn failed(checks: &[Check]) -> bool {
    checks.iter().any(|check| check.state == State::Fail)
}

/// Runs the checks that need no privilege.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] only when a check cannot be run at
/// all; a failed check is a result, not an error.
pub fn run(data_dir: &Path, port: u16) -> aerie_core::Result<Vec<Check>> {
    run_with(data_dir, port, true)
}

/// Runs the checks, and skips the Tailscale check when the operator chose not
/// to use it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the data directory cannot
/// be inspected.
pub fn run_with(data_dir: &Path, port: u16, tailscale: bool) -> aerie_core::Result<Vec<Check>> {
    let mut checks = Vec::new();

    #[cfg(unix)]
    {
        let uid = rustix::process::geteuid().as_raw();
        if uid == 0 {
            checks.push(Check::new(
                "not-root",
                State::Warn,
                "this process is root; the installer should run as the service user",
            ));
        } else {
            checks.push(Check::new(
                "not-root",
                State::Pass,
                "the installer is not running as root",
            ));
        }
    }

    if data_dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(data_dir)
                .map_err(|e| {
                    aerie_core::AerieError::Storage(format!("stat the data directory: {e}"))
                })?
                .permissions()
                .mode()
                & 0o777;
            if mode & 0o077 == 0 {
                checks.push(Check::new(
                    "data-directory",
                    State::Pass,
                    &format!("the data directory exists with mode {mode:o}"),
                ));
            } else {
                checks.push(Check::new(
                    "data-directory",
                    State::Fail,
                    &format!("the data directory mode is {mode:o}; it must be 0700"),
                ));
            }
        }
        #[cfg(not(unix))]
        checks.push(Check::new(
            "data-directory",
            State::Pass,
            "the data directory exists",
        ));
    } else {
        checks.push(Check::new(
            "data-directory",
            State::Warn,
            "the data directory does not exist yet; the installer will create it with mode 0700",
        ));
    }

    // The port must be free. Bind and drop is the only honest test.
    match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            drop(listener);
            checks.push(Check::new(
                "port",
                State::Pass,
                &format!("port {port} is free on loopback"),
            ));
        }
        Err(error) => checks.push(Check::new(
            "port",
            State::Fail,
            &format!("port {port} is not free: {error}"),
        )),
    }

    if tailscale {
        checks.push(match crate::tailscale::detect() {
            Ok(ready) => match ready.blocker() {
                Ok(()) => Check::new("tailscale", State::Pass, "the node is ready"),
                Err(error) => Check::new("tailscale", State::Warn, &error.to_string()),
            },
            Err(error) => Check::new(
                "tailscale",
                State::Warn,
                &format!("{error}; the hub can still serve on loopback"),
            ),
        });
    } else {
        checks.push(Check::new(
            "tailscale",
            State::Pass,
            "not used: the hub stays on loopback",
        ));
    }

    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_reported() {
        let checks = vec![
            Check::new("a", State::Pass, "fine"),
            Check::new("b", State::Fail, "broken"),
        ];
        assert!(failed(&checks));
        assert_eq!(checks[1].state.as_str(), "fail");
    }

    #[test]
    fn a_warning_is_not_a_failure() {
        let checks = vec![Check::new("a", State::Warn, "look at this")];
        assert!(!failed(&checks));
    }

    #[test]
    fn a_data_directory_with_a_loose_mode_fails() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let checks = run(dir.path(), 0).unwrap();
        let data = checks
            .iter()
            .find(|check| check.name == "data-directory")
            .cloned();
        assert!(data.is_some());
        #[cfg(unix)]
        assert_eq!(data.map(|check| check.state), Some(State::Fail));
    }

    #[test]
    fn a_missing_directory_only_warns() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-yet");
        let checks = run(&missing, 0).unwrap();
        let state = checks
            .iter()
            .find(|check| check.name == "data-directory")
            .map(|check| check.state);
        assert_eq!(state, Some(State::Warn));
    }
}
