//! The persistence baseline and the revert of an unapproved change.
//!
//! A persistence change is a change to a file that decides what runs later: an
//! `authorized_keys` file, a shell profile, a cron entry, a service unit. Those
//! files are how an intruder keeps a foothold, so the agent keeps a copy of each
//! one it protects and puts the copy back when the live file no longer matches.
//!
//! # A timer, not a watch
//!
//! There is no file-watch dependency in this workspace, so the check reads the
//! files and compares hashes. Three things run it: the watch task that
//! `connect_forever` starts, every `persist.interval_secs` while the agent
//! serves; the check after every job the agent finishes; and `aerie-agent persist
//! check` on demand. The latency between a change and its revert is therefore one
//! interval, one job, or one command — seconds on a serving agent, which is the
//! promise this paragraph makes, and not the instant of the write.
//!
//! # Every change is reverted
//!
//! There is no approved-change path yet, so a change is reverted whether or not
//! somebody meant it. That fails closed and it is inconvenient in the way a
//! fail-closed rule is: an operator who wants to change a protected file runs
//! `aerie-agent persist baseline` afterwards, which is a deliberate act with an
//! audit row.
//!
//! # A missing file is a change
//!
//! A file that was deleted is put back. A rule that only compared hashes would
//! treat "gone" as "nothing to compare" and let a deletion through, and a
//! deletion of `authorized_keys` is the same class of event as an edit.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};

/// The directory that holds the saved copies.
pub const BASELINE_DIR: &str = "persist-baseline";

/// The file that lists the protected paths and their hashes.
pub const BASELINE_FILE: &str = "persist-baseline.json";

/// One protected file and the copy of it that the agent restores.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The absolute path that is protected.
    pub path: String,
    /// The SHA-256 of the bytes that the baseline holds.
    pub sha256: String,
    /// The file name, inside the baseline directory, that holds those bytes.
    pub copy: String,
}

/// What one check found.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// The path.
    pub path: String,
    /// The hash the baseline holds.
    pub expected: String,
    /// The hash that was found, or `None` when the file was missing.
    pub found: Option<String>,
    /// True when the baseline copy was written back.
    pub reverted: bool,
    /// Why the revert did not happen, when it did not.
    pub problem: Option<String>,
}

/// Returns the baseline directory.
#[must_use]
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(BASELINE_DIR)
}

/// Returns the baseline file.
#[must_use]
pub fn baseline_path(data_dir: &Path) -> PathBuf {
    data_dir.join(BASELINE_FILE)
}

/// Reads the baseline, and returns an empty list when there is none.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file exists and cannot be read, and
/// [`AerieError::Invalid`] when it is not a baseline.
pub fn read_baseline(data_dir: &Path) -> Result<Vec<Entry>> {
    let path = baseline_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "read {}: {error}",
                path.display()
            )));
        }
    };
    serde_json::from_str(&text).map_err(|e| {
        AerieError::Invalid(format!(
            "the baseline at {} is not readable: {e}",
            path.display()
        ))
    })
}

/// Writes the baseline with mode `0600`.
fn write_baseline(data_dir: &Path, entries: &[Entry]) -> Result<()> {
    let path = baseline_path(data_dir);
    let text = serde_json::to_string_pretty(entries)
        .map_err(|e| AerieError::Internal(format!("render the baseline: {e}")))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| AerieError::Storage(format!("open {}: {e}", path.display())))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600))
        .map_err(|e| AerieError::Storage(format!("set the mode of {}: {e}", path.display())))?;
    Ok(())
}

/// Records a baseline for every path, and returns how many files it holds.
///
/// The copy is written with mode `0600`, because a copy of a profile or a key
/// file is as sensitive as the file.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a relative path, and
/// [`AerieError::Storage`] when a file cannot be read or a copy cannot be
/// written.
pub fn record(data_dir: &Path, paths: &[String]) -> Result<Vec<Entry>> {
    let base = dir(data_dir);
    std::fs::create_dir_all(&base)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", base.display())))?;
    let mut entries = Vec::with_capacity(paths.len());
    for path in paths {
        if !Path::new(path).is_absolute() {
            return Err(AerieError::Invalid(format!(
                "the path {path} is not absolute; a baseline holds absolute paths only"
            )));
        }
        let bytes =
            std::fs::read(path).map_err(|e| AerieError::Storage(format!("read {path}: {e}")))?;
        let sha256 = aerie_core::hash::sha256_hex(&bytes);
        let copy = base.join(&sha256);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&copy)
            .map_err(|e| AerieError::Storage(format!("open {}: {e}", copy.display())))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| AerieError::Storage(format!("write {}: {e}", copy.display())))?;
        entries.push(Entry {
            path: path.clone(),
            copy: sha256.clone(),
            sha256,
        });
    }
    write_baseline(data_dir, &entries)?;
    Ok(entries)
}

/// Compares every protected file with its baseline and restores what changed.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the baseline names a copy that is
/// missing, because a baseline without its copy cannot restore anything and must
/// not pretend it can.
pub fn check(data_dir: &Path) -> Result<Vec<Change>> {
    let entries = read_baseline(data_dir)?;
    let base = dir(data_dir);
    let mut changes = Vec::new();
    for entry in entries {
        let found = match std::fs::read(&entry.path) {
            Ok(bytes) => Some(aerie_core::hash::sha256_hex(&bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                changes.push(Change {
                    path: entry.path,
                    expected: entry.sha256,
                    found: None,
                    reverted: false,
                    problem: Some(format!("read the file: {error}")),
                });
                continue;
            }
        };
        if found.as_deref() == Some(entry.sha256.as_str()) {
            continue;
        }
        let copy = base.join(&entry.copy);
        let bytes = std::fs::read(&copy).map_err(|error| {
            AerieError::Invalid(format!(
                "the baseline for {} names the copy {} and it cannot be read: {error}",
                entry.path,
                copy.display()
            ))
        })?;
        let outcome = crate::fsops::write_locked(Path::new(&entry.path), &bytes, None);
        changes.push(Change {
            path: entry.path,
            expected: entry.sha256,
            found,
            reverted: outcome.is_ok(),
            problem: outcome.err().map(|error| error.to_string()),
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protected(dir: &Path) -> PathBuf {
        let path = dir.join("authorized_keys");
        std::fs::write(&path, b"ssh-ed25519 AAAA owner\n").unwrap();
        path
    }

    fn data_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn an_edited_file_is_put_back() {
        let temp = data_dir();
        let file = protected(temp.path());
        record(
            &temp.path().join("agent"),
            &[file.to_string_lossy().into_owned()],
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 BBBB intruder\n").unwrap();
        let changes = check(&temp.path().join("agent")).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(changes[0].reverted);
        assert_ne!(
            changes[0].found.as_deref(),
            Some(changes[0].expected.as_str())
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "ssh-ed25519 AAAA owner\n",
            "the file was not restored"
        );
    }

    #[test]
    fn a_deleted_file_is_put_back() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        record(&agent, &[file.to_string_lossy().into_owned()]).unwrap();
        std::fs::remove_file(&file).unwrap();
        let changes = check(&agent).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(changes[0].reverted);
        assert!(changes[0].found.is_none(), "a missing file has no hash");
        assert!(file.is_file(), "the deleted file was not restored");
    }

    #[test]
    fn an_unchanged_file_is_not_touched() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        record(&agent, &[file.to_string_lossy().into_owned()]).unwrap();
        let before = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert!(check(&agent).unwrap().is_empty());
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before,
            "an unchanged file was rewritten"
        );
    }

    #[test]
    fn the_copy_and_the_baseline_are_private() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let entries = record(&agent, &[file.to_string_lossy().into_owned()]).unwrap();
        let baseline = baseline_path(&agent);
        assert_eq!(
            std::fs::metadata(&baseline).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let copy = dir(&agent).join(&entries[0].copy);
        assert_eq!(
            std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600,
            "a copy of a secret file is readable by others"
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        let temp = data_dir();
        let error = record(&temp.path().join("agent"), &["etc/ssh/x".to_owned()]).unwrap_err();
        assert_eq!(error.code(), "invalid");
    }

    #[test]
    fn a_baseline_without_its_copy_is_an_error() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let entries = record(&agent, &[file.to_string_lossy().into_owned()]).unwrap();
        std::fs::remove_file(dir(&agent).join(&entries[0].copy)).unwrap();
        std::fs::write(&file, b"changed\n").unwrap();
        let error = check(&agent).unwrap_err();
        assert!(
            error.to_string().contains("cannot be read"),
            "a missing copy was not reported: {error}"
        );
    }

    #[test]
    fn no_baseline_is_not_an_error() {
        let temp = data_dir();
        assert!(check(&temp.path().join("agent")).unwrap().is_empty());
    }
}
