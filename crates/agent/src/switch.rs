//! The local kill switch.
//!
//! The switch is a file in the data directory, and it does not need the hub.
//! An operator who believes the machine is compromised runs `aerie-agent panic`
//! on the machine itself: the agent cancels the running jobs and refuses the
//! next one, whatever the hub asks for.
//!
//! It is a file and not a database row for the same reason the fleet hold is a
//! row: the state must survive a restart. It is a file and not a row because the
//! switch must work when the store will not open.
//!
//! Removing the file is not enough by itself, because a running agent caches the
//! decision for one job. `aerie-agent resume` is the supported way back, and it
//! writes an audit-shaped line to the log.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// The file that holds the switch. Its presence means the agent is stopped.
pub const FLAG_FILE: &str = "kill-switch";

/// Returns the path of the switch file.
#[must_use]
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FLAG_FILE)
}

/// The switch, when it is engaged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Engaged {
    /// When the switch went in, in Unix seconds.
    pub since: i64,
    /// Why the operator stopped the machine.
    pub reason: String,
}

/// Returns the switch, when it is engaged.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file exists but cannot be read.
pub fn state(data_dir: &Path) -> Result<Option<Engaged>> {
    match std::fs::read_to_string(path(data_dir)) {
        Ok(text) => Ok(Some(parse(&text))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AerieError::Storage(format!(
            "read {}: {error}",
            path(data_dir).display()
        ))),
    }
}

/// Reads the file body. A body without a timestamp is still a reason, because a
/// person may have written the file by hand.
#[must_use]
pub fn parse(text: &str) -> Engaged {
    let text = text.trim_end_matches(['\n', '\r']);
    match text.split_once('\t') {
        Some((stamp, reason)) if stamp.trim().parse::<i64>().is_ok() => Engaged {
            since: stamp.trim().parse().unwrap_or_default(),
            reason: reason.trim().to_owned(),
        },
        _ => Engaged {
            since: 0,
            reason: text.trim().to_owned(),
        },
    }
}

/// Returns true when the switch is engaged, and false when it cannot be read.
///
/// A switch that cannot be read is a switch that cannot be trusted, so the
/// caller refuses the job. This function is deliberately not `Result`: the hot
/// path must not fail open.
#[must_use]
pub fn engaged(data_dir: &Path) -> bool {
    match std::fs::metadata(path(data_dir)) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Engages the switch with a reason.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the reason is empty, because the next
/// person must know why the machine stopped, and [`AerieError::Storage`] when
/// the file cannot be written.
pub fn engage(data_dir: &Path, reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid(
            "the kill switch needs a reason, so the next person knows why".to_owned(),
        ));
    }
    std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", data_dir.display())))?;
    let text = format!("{}\t{reason}\n", aerie_core::now_unix());
    write_private(&path(data_dir), &text)
}

/// Releases the switch.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file cannot be removed.
pub fn release(data_dir: &Path) -> Result<bool> {
    match std::fs::remove_file(path(data_dir)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(AerieError::Storage(format!(
            "remove {}: {error}",
            path(data_dir).display()
        ))),
    }
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", path.display())))?;
    file.write_all(text.as_bytes())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| AerieError::Storage(format!("set the mode of {}: {e}", path.display())))
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_fresh_agent_is_not_stopped() {
        let dir = dir();
        assert!(!engaged(dir.path()));
        assert!(state(dir.path()).unwrap().is_none());
    }

    #[test]
    fn engaging_stops_the_agent_and_keeps_the_reason() {
        let dir = dir();
        engage(dir.path(), "unknown process").unwrap();
        assert!(engaged(dir.path()));
        let held = state(dir.path()).unwrap().unwrap();
        assert_eq!(held.reason, "unknown process");
        assert!(held.since > 0);
    }

    #[test]
    fn a_switch_without_a_reason_is_refused() {
        let dir = dir();
        assert!(engage(dir.path(), "  ").is_err());
        assert!(!engaged(dir.path()));
    }

    #[test]
    fn a_hand_written_file_is_a_reason_without_a_time() {
        let held = parse("the fans are loud\n");
        assert_eq!(held.reason, "the fans are loud");
        assert_eq!(held.since, 0);
    }

    #[test]
    fn a_release_clears_the_switch_once() {
        let dir = dir();
        engage(dir.path(), "drill").unwrap();
        assert!(release(dir.path()).unwrap());
        assert!(!release(dir.path()).unwrap());
        assert!(!engaged(dir.path()));
    }

    #[cfg(unix)]
    #[test]
    fn the_switch_is_private_to_the_service_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir();
        engage(dir.path(), "drill").unwrap();
        let mode = std::fs::metadata(path(dir.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
