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

/// The file that holds the persistence grants this machine received from the hub.
pub const GRANTS_FILE: &str = "persist-grants.json";

/// The directory that holds the baselines this machine replaced.
pub const HISTORY_DIR: &str = "persist-history";

/// The file that lists the replaced baselines, with the approval that replaced each.
pub const HISTORY_FILE: &str = "persist-history.json";

/// How many replaced baselines one path keeps unless the config says otherwise.
#[cfg(test)]
pub const DEFAULT_HISTORY_KEEP: u64 = crate::config::DEFAULT_PERSIST_HISTORY_KEEP;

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

/// One baseline this machine replaced, and what replaced it.
///
/// The copy lives in [`HISTORY_DIR`] under the hash, mode `0600`, for the same reason the live
/// baseline copy does: it is the file. The record travels in the report, and it carries the hash
/// and the approval but never a line of the content (ADR 0035, ADR 0035's note of 2026-11-10).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    /// The absolute path the version belongs to.
    pub path: String,
    /// The SHA-256 of the bytes the version holds.
    pub sha256: String,
    /// When the baseline was replaced, in Unix seconds.
    pub replaced_at: i64,
    /// The approval that replaced it, or `baseline` when `aerie-agent persist baseline` did.
    pub replaced_by: String,
}

/// What one rollback did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolledBack {
    /// The path that was restored.
    pub path: String,
    /// The hash the baseline held before the rollback.
    pub from: String,
    /// The hash the baseline holds now, which is the version that was restored.
    pub to: String,
    /// The approval that allowed the rollback.
    pub approval_id: String,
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
    /// The approval that allowed the change, when one did. A change with this set
    /// became the new baseline and was not reverted.
    #[serde(default)]
    pub approved: Option<String>,
    /// A bounded description of the change that holds no content, or `None` when
    /// the baseline copy cannot be read.
    #[serde(default)]
    pub summary: Option<aerie_core::persist::Summary>,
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

/// Returns the directory that holds the copies this machine replaced.
#[must_use]
pub fn history_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(HISTORY_DIR)
}

/// Returns the file that lists the replaced baselines.
#[must_use]
pub fn history_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HISTORY_FILE)
}

/// Reads the kept history, and returns an empty list when there is none.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file exists and cannot be read, and
/// [`AerieError::Invalid`] when it is not a history.
pub fn read_history(data_dir: &Path) -> Result<Vec<Version>> {
    let path = history_path(data_dir);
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
            "the history at {} is not readable: {e}",
            path.display()
        ))
    })
}

/// Writes the history with mode `0600`.
fn write_history(data_dir: &Path, versions: &[Version]) -> Result<()> {
    let path = history_path(data_dir);
    let text = serde_json::to_string_pretty(versions)
        .map_err(|e| AerieError::Internal(format!("render the history: {e}")))?;
    write_private(&path, text.as_bytes())
}

/// Writes bytes to a file with mode `0600`.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| AerieError::Storage(format!("open {}: {e}", path.display())))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o600))
        .map_err(|e| AerieError::Storage(format!("set the mode of {}: {e}", path.display())))?;
    Ok(())
}

/// Keeps the copy of one baseline that is about to be replaced.
///
/// The copy is written before the baseline entry moves, so a crash between the two leaves the old
/// content in the history and the old baseline in place: a second run of the same change rewrites
/// the same file, because a version is named by its hash.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the history copy cannot be written, and
/// [`AerieError::Invalid`] when the baseline names a copy that is missing — a copy that cannot be
/// kept must stop the replacement rather than happen without it.
fn keep(data_dir: &Path, entry: &Entry, replaced_by: &str) -> Result<Version> {
    let source = dir(data_dir).join(&entry.copy);
    let bytes = std::fs::read(&source).map_err(|error| {
        AerieError::Invalid(format!(
            "the baseline for {} names the copy {} and it cannot be kept: {error}",
            entry.path,
            source.display()
        ))
    })?;
    let history = history_dir(data_dir);
    std::fs::create_dir_all(&history)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", history.display())))?;
    let copy = history.join(&entry.sha256);
    write_private(&copy, &bytes)?;
    Ok(Version {
        path: entry.path.clone(),
        sha256: entry.sha256.clone(),
        replaced_at: aerie_core::now_unix(),
        replaced_by: replaced_by.to_owned(),
    })
}

/// Adds one kept version to the list, replacing the record for the same content.
///
/// One path holds one record per content hash. A second record for the same hash would offer a
/// rollback to a version the machine already lists, and would spend one of the retention slots on
/// a copy it is not keeping twice.
fn push_version(history: &mut Vec<Version>, version: Version) {
    if let Some(held) = history
        .iter_mut()
        .find(|held| held.path == version.path && held.sha256 == version.sha256)
    {
        *held = version;
    } else {
        history.push(version);
    }
}

/// Drops the oldest versions of each path past `keep`, and never the newest one.
///
/// The newest previous copy is the one a rollback needs, so the floor is one however low the
/// config goes: a retention rule that removed the only rollback point would be worse than no
/// retention at all. A version's file is removed only when no path still refers to it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a file cannot be removed.
fn retain(data_dir: &Path, versions: &mut Vec<Version>, keep: u64) -> Result<()> {
    let keep = usize::try_from(keep.max(1)).unwrap_or(usize::MAX);
    let mut paths: Vec<String> = versions.iter().map(|v| v.path.clone()).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        // The list is in the order the baselines were replaced, so the last entry of a path is
        // its newest previous copy and the first is the one this rule is allowed to forget. Time
        // is not the order here: two replacements in the same second must still have an order.
        let held: Vec<usize> = versions
            .iter()
            .enumerate()
            .filter(|(_, version)| version.path == path)
            .map(|(index, _)| index)
            .collect();
        let drop_count = held.len().saturating_sub(keep);
        let dropped: Vec<usize> = held.into_iter().take(drop_count).collect();
        for index in dropped.into_iter().rev() {
            versions.remove(index);
        }
    }
    // A hash is shared by every path that once held it, so a file goes only when nothing names it.
    let history = history_dir(data_dir);
    let named: std::collections::HashSet<&str> = versions
        .iter()
        .map(|version| version.sha256.as_str())
        .collect();
    if let Ok(entries) = std::fs::read_dir(&history) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !named.contains(name.as_str()) {
                std::fs::remove_file(entry.path()).map_err(|e| {
                    AerieError::Storage(format!("remove {}: {e}", entry.path().display()))
                })?;
            }
        }
    }
    Ok(())
}

/// Returns the kept versions of one path, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the history cannot be read.
pub fn versions(data_dir: &Path, path: &str) -> Result<Vec<Version>> {
    let mut held: Vec<Version> = read_history(data_dir)?
        .into_iter()
        .filter(|version| version.path == path)
        .collect();
    // Newest first: the list is append-ordered, and the newest previous copy is the one a
    // rollback is most likely to name.
    held.reverse();
    Ok(held)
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
    let text = serde_json::to_string_pretty(entries)
        .map_err(|e| AerieError::Internal(format!("render the baseline: {e}")))?;
    write_private(&baseline_path(data_dir), text.as_bytes())
}

/// Records a baseline for every path, and returns how many files it holds.
///
/// The copy is written with mode `0600`, because a copy of a profile or a key
/// file is as sensitive as the file.
///
/// A baseline that this command replaces is kept in the history first, so
/// `persist baseline` cannot be the one way to lose the content a rollback would
/// restore. It is recorded as replaced by `baseline` rather than by an approval,
/// because nobody signed it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a relative path, and
/// [`AerieError::Storage`] when a file cannot be read or a copy cannot be
/// written.
pub fn record(data_dir: &Path, paths: &[String], keep_limit: u64) -> Result<Vec<Entry>> {
    let base = dir(data_dir);
    std::fs::create_dir_all(&base)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", base.display())))?;
    let previous = read_baseline(data_dir)?;
    let mut history = read_history(data_dir)?;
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
        // The old content is kept before the new content becomes the baseline.
        if let Some(old) = previous.iter().find(|entry| entry.path == *path)
            && old.sha256 != sha256
        {
            push_version(&mut history, keep(data_dir, old, "baseline")?);
        }
        let copy = base.join(&sha256);
        write_private(&copy, &bytes)?;
        entries.push(Entry {
            path: path.clone(),
            copy: sha256.clone(),
            sha256,
        });
    }
    retain(data_dir, &mut history, keep_limit)?;
    write_history(data_dir, &history)?;
    write_baseline(data_dir, &entries)?;
    Ok(entries)
}

/// Reads the persistence grants this machine received, dropping the expired ones.
///
/// An expired grant is dropped rather than kept for a report: it can never be
/// spent, and a list that held it would suggest the approval still stands.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file exists and cannot be read, and
/// [`AerieError::Invalid`] when it is not a list of grants.
pub fn grants(data_dir: &Path) -> Result<Vec<aerie_policy::grant::ApprovalGrant>> {
    let path = data_dir.join(GRANTS_FILE);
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
    let held: Vec<aerie_policy::grant::ApprovalGrant> = serde_json::from_str(&text)
        .map_err(|e| AerieError::Invalid(format!("{} is not a grant list: {e}", path.display())))?;
    let now = aerie_core::now_unix();
    Ok(held
        .into_iter()
        .filter(|grant| grant.body.expires_at > now)
        .collect())
}

/// Adds the grants the hub sent and returns how many were new.
///
/// A grant that is already held is not added twice, because a reconnect resends
/// the same approvals. The file is written with mode `0600`: a grant is a
/// capability, and a copy of one is as good as the original.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file cannot be written.
pub fn add_grants(
    data_dir: &Path,
    incoming: &[aerie_policy::grant::ApprovalGrant],
) -> Result<usize> {
    let mut held = grants(data_dir)?;
    let before = held.len();
    for grant in incoming {
        if held
            .iter()
            .any(|have| have.body.approval_id == grant.body.approval_id)
        {
            continue;
        }
        held.push(grant.clone());
    }
    held.sort_by(|left, right| left.body.approval_id.cmp(&right.body.approval_id));
    write_grants(data_dir, &held)?;
    Ok(held.len() - before)
}

/// Writes the grant list with mode `0600`.
fn write_grants(data_dir: &Path, held: &[aerie_policy::grant::ApprovalGrant]) -> Result<()> {
    let path = data_dir.join(GRANTS_FILE);
    let text = serde_json::to_string_pretty(held)
        .map_err(|e| AerieError::Internal(format!("render the grants: {e}")))?;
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

/// Removes one grant after it was spent.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the file cannot be written.
pub fn forget_grant(data_dir: &Path, approval_id: &str) -> Result<()> {
    let held = grants(data_dir)?;
    let kept: Vec<_> = held
        .into_iter()
        .filter(|grant| grant.body.approval_id != approval_id)
        .collect();
    write_grants(data_dir, &kept)
}

/// Describes one change without its content.
///
/// The baseline copy is the only side the agent holds that the live file no longer
/// matches, so both are read here. A copy that cannot be read gives no summary
/// rather than a wrong one.
fn summary_of(
    data_dir: &Path,
    entry: &Entry,
    live: Option<&[u8]>,
) -> Option<aerie_core::persist::Summary> {
    let copy = std::fs::read(dir(data_dir).join(&entry.copy)).ok()?;
    Some(aerie_core::persist::summarize(&copy, live))
}

/// Compares every protected file with its baseline and reports what differs.
///
/// Unlike [`check`], this changes nothing. It is what the agent reports to the
/// hub so an operator can see a pending change, and it is what a check reads
/// before it decides.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a protected file cannot be read for a
/// reason other than absence.
pub fn scan(data_dir: &Path) -> Result<Vec<Change>> {
    let entries = read_baseline(data_dir)?;
    let mut changes = Vec::new();
    for entry in entries {
        let (found, live) = match std::fs::read(&entry.path) {
            Ok(bytes) => (Some(aerie_core::hash::sha256_hex(&bytes)), Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(error) => {
                changes.push(Change {
                    path: entry.path,
                    expected: entry.sha256,
                    found: None,
                    reverted: false,
                    problem: Some(format!("read the file: {error}")),
                    approved: None,
                    summary: None,
                });
                continue;
            }
        };
        if found.as_deref() == Some(entry.sha256.as_str()) {
            continue;
        }
        let summary = summary_of(data_dir, &entry, live.as_deref());
        changes.push(Change {
            path: entry.path,
            expected: entry.sha256,
            summary,
            found,
            reverted: false,
            problem: None,
            approved: None,
        });
    }
    Ok(changes)
}

/// Describes one protected file's change *with* its lines, redacted and bounded.
///
/// This is what an approver reads on the command line. It is deliberately not part of [`scan`]:
/// the report the agent sends to the hub carries a summary and no content, and this function is
/// how the content is read where the file is (ADR 0035, plan §7.49.224).
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the path is not protected, and
/// [`AerieError::Storage`] when the baseline copy or the file cannot be read.
pub fn describe_change(data_dir: &Path, path: &str) -> Result<String> {
    let entries = read_baseline(data_dir)?;
    let entry = entries
        .into_iter()
        .find(|entry| entry.path == path)
        .ok_or_else(|| AerieError::NotFound(format!("{path} is not a protected path")))?;
    let copy = std::fs::read(dir(data_dir).join(&entry.copy))
        .map_err(|e| AerieError::Storage(format!("read the baseline copy: {e}")))?;
    let live = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(AerieError::Storage(format!("read {path}: {error}"))),
    };
    match aerie_core::persist::describe_diff(&copy, live.as_deref()) {
        Some(diff) if diff.is_empty() => {
            Ok("the file matches the baseline; there is no diff".to_owned())
        }
        Some(diff) => Ok(diff),
        None => Err(AerieError::Invalid(format!(
            "{path} is a binary file, a missing file, or larger than {} bytes, so it has no \
             readable diff; the summary is what the hub reported",
            aerie_core::persist::MAX_SUMMARY_BYTES
        ))),
    }
}

/// Makes the live content of one path the protected content.
///
/// This is what an approved change does: the file stays as it is, and the
/// baseline and its copy become the live bytes, so the next check finds a match.
/// A path that was gone cannot be approved this way, because there is no content
/// to protect.
///
/// The baseline that this replaces is kept first, named by the approval that
/// replaced it, so a rollback has somewhere to go.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the path has no baseline entry, and
/// [`AerieError::Storage`] when the file or the baseline cannot be written.
pub fn approve(data_dir: &Path, path: &str, approval_id: &str, keep_limit: u64) -> Result<Entry> {
    let mut entries = read_baseline(data_dir)?;
    if !entries.iter().any(|entry| entry.path == path) {
        return Err(AerieError::Invalid(format!(
            "{path} is not a protected path on this machine"
        )));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        AerieError::Invalid(format!(
            "{path} was approved and cannot be read, so there is no content to protect: {error}"
        ))
    })?;
    let sha256 = aerie_core::hash::sha256_hex(&bytes);
    let base = dir(data_dir);
    std::fs::create_dir_all(&base)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", base.display())))?;
    let mut history = read_history(data_dir)?;
    if let Some(old) = entries.iter().find(|entry| entry.path == path)
        && old.sha256 != sha256
    {
        push_version(&mut history, keep(data_dir, old, approval_id)?);
    }
    write_private(&base.join(&sha256), &bytes)?;
    let entry = Entry {
        path: path.to_owned(),
        copy: sha256.clone(),
        sha256,
    };
    for held in &mut entries {
        if held.path == path {
            *held = entry.clone();
        }
    }
    retain(data_dir, &mut history, keep_limit)?;
    write_history(data_dir, &history)?;
    write_baseline(data_dir, &entries)?;
    Ok(entry)
}

/// Puts one kept version of a path back, and keeps the baseline it replaced.
///
/// The copy is the authority, not the hash the caller named: the bytes are read from the history
/// and hashed again, and a copy that does not hash to the version it is filed under is refused.
/// A kept history that can be edited is not a history, and a rollback is the one reader that would
/// otherwise write an edited copy back over a live file.
///
/// The baseline the rollback replaces goes into the history first, named by the rollback's own
/// approval, so rolling back is itself something that can be rolled back.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the path has no kept version with that hash and
/// [`AerieError::Invalid`] when the kept copy does not hash to it, and [`AerieError::Storage`]
/// when the file or the baseline cannot be written.
pub fn rollback(
    data_dir: &Path,
    path: &str,
    version: &str,
    approval_id: &str,
    keep_limit: u64,
) -> Result<Option<RolledBack>> {
    let mut entries = read_baseline(data_dir)?;
    let Some(current) = entries.iter().find(|entry| entry.path == path).cloned() else {
        return Err(AerieError::NotFound(format!(
            "{path} is not a protected path on this machine, so there is nothing to roll back"
        )));
    };
    if current.sha256 == version {
        // The baseline already holds this version: a rollback would archive a copy of itself and
        // spend an approval on a write that changes nothing.
        return Ok(None);
    }
    let mut history = read_history(data_dir)?;
    if !history
        .iter()
        .any(|held| held.path == path && held.sha256 == version)
    {
        return Err(AerieError::NotFound(format!(
            "{path} has no kept version {version} on this machine, so there is nothing to restore"
        )));
    }
    let copy = history_dir(data_dir).join(version);
    let bytes = std::fs::read(&copy).map_err(|error| {
        AerieError::Storage(format!(
            "the kept copy {} cannot be read: {error}",
            copy.display()
        ))
    })?;
    if aerie_core::hash::sha256_hex(&bytes) != version {
        return Err(AerieError::Invalid(format!(
            "the kept copy of {path} does not hash to {version}, so it is not the version it is \
             filed under and it was not written back"
        )));
    }
    crate::fsops::write_locked(Path::new(path), &bytes, None)
        .map_err(|error| AerieError::Storage(format!("{path} could not be restored: {error}")))?;
    // The version is the baseline again, so it stops being a previous copy: a history entry for
    // the content that is live would offer a rollback that changes nothing.
    history.retain(|held| !(held.path == path && held.sha256 == version));
    push_version(&mut history, keep(data_dir, &current, approval_id)?);
    let base = dir(data_dir);
    std::fs::create_dir_all(&base)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", base.display())))?;
    write_private(&base.join(version), &bytes)?;
    let entry = Entry {
        path: path.to_owned(),
        copy: version.to_owned(),
        sha256: version.to_owned(),
    };
    for held in &mut entries {
        if held.path == path {
            *held = entry.clone();
        }
    }
    retain(data_dir, &mut history, keep_limit)?;
    write_history(data_dir, &history)?;
    write_baseline(data_dir, &entries)?;
    Ok(Some(RolledBack {
        path: path.to_owned(),
        from: current.sha256,
        to: version.to_owned(),
        approval_id: approval_id.to_owned(),
    }))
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
        let (found, live) = match std::fs::read(&entry.path) {
            Ok(bytes) => (Some(aerie_core::hash::sha256_hex(&bytes)), Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(error) => {
                changes.push(Change {
                    path: entry.path,
                    expected: entry.sha256,
                    found: None,
                    reverted: false,
                    problem: Some(format!("read the file: {error}")),
                    approved: None,
                    summary: None,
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
        let summary = summary_of(data_dir, &entry, live.as_deref());
        changes.push(Change {
            path: entry.path,
            expected: entry.sha256,
            summary,
            found,
            reverted: outcome.is_ok(),
            problem: outcome.err().map(|error| error.to_string()),
            approved: None,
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
            DEFAULT_HISTORY_KEEP,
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
    fn the_diff_shows_an_edit_and_refuses_a_path_this_machine_does_not_protect() {
        let temp = data_dir();
        let file = protected(temp.path());
        let data = temp.path().join("agent");
        record(
            &data,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA owner\nssh-ed25519 CCCC second\n").unwrap();

        let diff = describe_change(&data, &file.to_string_lossy()).unwrap();
        assert!(diff.contains("+ssh-ed25519 CCCC second"), "{diff}");
        assert!(!diff.contains("-ssh-ed25519 AAAA owner"), "{diff}");

        // The baseline is the authority on what this machine protects, so a path that is not in it
        // is refused rather than read.
        let refused = describe_change(&data, "/etc/shadow").unwrap_err();
        assert!(matches!(refused, AerieError::NotFound(_)), "{refused:?}");
    }

    #[test]
    fn a_file_that_matches_its_baseline_has_no_diff() {
        let temp = data_dir();
        let file = protected(temp.path());
        let data = temp.path().join("agent");
        record(
            &data,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        let text = describe_change(&data, &file.to_string_lossy()).unwrap();
        assert!(text.contains("matches the baseline"), "{text}");
    }

    #[test]
    fn a_deleted_file_is_put_back() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        record(
            &agent,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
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
        record(
            &agent,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        let before = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert!(check(&agent).unwrap().is_empty());
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before,
            "an unchanged file was rewritten"
        );
    }

    #[test]
    fn a_scan_describes_the_change_and_holds_no_line_of_it() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        record(
            &agent,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(
            &file,
            b"ssh-ed25519 AAAA owner\n# added by the owner\nssh-ed25519 CCCC second\n",
        )
        .unwrap();
        let changes = scan(&agent).unwrap();
        assert_eq!(changes.len(), 1);
        let summary = changes[0].summary.as_ref().expect("a summary is made");
        assert_eq!(summary.added_lines, 2);
        assert_eq!(summary.added.comment, 1);
        assert_eq!(summary.added.code, 1);

        // The test that matters: the summary is what leaves the machine, and it does not
        // carry the key that the change adds.
        let text = summary.describe();
        assert!(!text.contains("CCCC"), "{text}");
        assert!(!text.contains("ssh-ed25519"), "{text}");
        let json = serde_json::to_string(summary).unwrap();
        assert!(!json.contains("CCCC"), "{json}");
    }

    #[test]
    fn the_copy_and_the_baseline_are_private() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let entries = record(
            &agent,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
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
        let error = record(
            &temp.path().join("agent"),
            &["etc/ssh/x".to_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap_err();
        assert_eq!(error.code(), "invalid");
    }

    #[test]
    fn a_baseline_without_its_copy_is_an_error() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let entries = record(
            &agent,
            &[file.to_string_lossy().into_owned()],
            DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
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

    #[test]
    fn an_approved_change_keeps_the_copy_it_replaced() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        let first = record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"ssh-ed25519 BBBB added\n").unwrap();
        let live = aerie_core::hash::sha256_hex(b"ssh-ed25519 BBBB added\n");
        approve(&agent, &path, "approval-1", DEFAULT_HISTORY_KEEP).unwrap();

        let kept = versions(&agent, &path).unwrap();
        assert_eq!(kept.len(), 1, "the replaced baseline was not kept");
        assert_eq!(kept[0].sha256, first[0].sha256);
        assert_eq!(kept[0].replaced_by, "approval-1");
        let bytes = std::fs::read(history_dir(&agent).join(&kept[0].sha256)).unwrap();
        assert_eq!(aerie_core::hash::sha256_hex(&bytes), kept[0].sha256);
        assert_eq!(
            read_baseline(&agent).unwrap()[0].sha256,
            live,
            "the approved content did not become the baseline"
        );
    }

    #[test]
    fn a_baseline_command_keeps_what_it_replaced_too() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        let first = record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"ssh-ed25519 CCCC\n").unwrap();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        let kept = versions(&agent, &path).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].sha256, first[0].sha256);
        assert_eq!(
            kept[0].replaced_by, "baseline",
            "an unsigned replacement must not name an approval"
        );
    }

    #[test]
    fn retention_keeps_the_newest_previous_copy_and_drops_the_oldest() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), 2).unwrap();
        let mut replaced = Vec::new();
        for n in 0..4 {
            replaced.push(read_baseline(&agent).unwrap()[0].sha256.clone());
            std::fs::write(&file, format!("content {n}\n")).unwrap();
            approve(&agent, &path, &format!("approval-{n}"), 2).unwrap();
        }
        let kept = versions(&agent, &path).unwrap();
        assert_eq!(kept.len(), 2, "retention did not hold the limit");
        // The newest previous copy is the one the last approval replaced, and it is the one a
        // rollback would need: it must survive whatever the limit is.
        assert_eq!(kept[0].sha256, *replaced.last().unwrap());
        // The oldest copy is gone from the directory as well as from the list.
        assert!(
            !history_dir(&agent).join(&replaced[0]).exists(),
            "a dropped version left its copy behind"
        );
    }

    #[test]
    fn retention_never_drops_the_only_rollback_point() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), 0).unwrap();
        std::fs::write(&file, b"second\n").unwrap();
        approve(&agent, &path, "approval-1", 0).unwrap();
        assert_eq!(
            versions(&agent, &path).unwrap().len(),
            1,
            "a limit below one removed the only rollback point"
        );
    }

    #[test]
    fn a_rollback_restores_the_kept_copy_and_keeps_the_one_it_replaced() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"ssh-ed25519 BBBB approved\n").unwrap();
        approve(&agent, &path, "approval-1", DEFAULT_HISTORY_KEEP).unwrap();
        let approved = read_baseline(&agent).unwrap()[0].sha256.clone();
        // Something changed the file again, and the change has no grant: the guard would put the
        // approved content back. The rollback is a decision about the baseline, not about this.
        std::fs::write(&file, b"ssh-ed25519 DDDD unapproved\n").unwrap();

        let previous = versions(&agent, &path).unwrap()[0].sha256.clone();
        let done = rollback(&agent, &path, &previous, "rollback-1", DEFAULT_HISTORY_KEEP)
            .unwrap()
            .expect("the rollback reported nothing");
        assert_eq!(done.from, approved);
        assert_eq!(done.to, previous);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "ssh-ed25519 AAAA owner\n",
            "the kept copy was not written back"
        );
        assert_eq!(read_baseline(&agent).unwrap()[0].sha256, previous);
        // The approved content is kept, so the rollback can be rolled back.
        let kept = versions(&agent, &path).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].sha256, approved);
        assert_eq!(kept[0].replaced_by, "rollback-1");
        // And nothing is left to revert.
        assert!(check(&agent).unwrap().is_empty());
    }

    #[test]
    fn a_rollback_can_itself_be_rolled_back() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"approved\n").unwrap();
        approve(&agent, &path, "approval-1", DEFAULT_HISTORY_KEEP).unwrap();
        let approved = read_baseline(&agent).unwrap()[0].sha256.clone();
        let original = versions(&agent, &path).unwrap()[0].sha256.clone();

        rollback(&agent, &path, &original, "rollback-1", DEFAULT_HISTORY_KEEP)
            .unwrap()
            .expect("the first rollback reported nothing");
        assert_eq!(read_baseline(&agent).unwrap()[0].sha256, original);

        rollback(&agent, &path, &approved, "rollback-2", DEFAULT_HISTORY_KEEP)
            .unwrap()
            .expect("the second rollback reported nothing");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "approved\n",
            "the rolled-back change was not restored in turn"
        );
        assert_eq!(read_baseline(&agent).unwrap()[0].sha256, approved);
        let kept = versions(&agent, &path).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].sha256, original);
        assert_eq!(kept[0].replaced_by, "rollback-2");
    }

    #[test]
    fn a_rollback_of_a_path_with_no_kept_version_is_refused() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        // Nothing has replaced the baseline, so there is nothing to restore. The hash is a
        // well-formed one that no copy was ever filed under, which is what a rollback of a change
        // that was never approved would name.
        let never = aerie_core::hash::sha256_hex(b"a change nobody approved\n");
        let error =
            rollback(&agent, &path, &never, "rollback-1", DEFAULT_HISTORY_KEEP).unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "ssh-ed25519 AAAA owner\n"
        );
    }

    #[test]
    fn a_rollback_to_a_kept_copy_that_was_edited_is_refused() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"approved\n").unwrap();
        approve(&agent, &path, "approval-1", DEFAULT_HISTORY_KEEP).unwrap();
        let previous = versions(&agent, &path).unwrap()[0].sha256.clone();
        // A kept copy that can be edited is not a history: the hash is checked against the bytes,
        // not against the name of the file.
        std::fs::write(history_dir(&agent).join(&previous), b"ssh-ed25519 EVIL\n").unwrap();

        let error =
            rollback(&agent, &path, &previous, "rollback-1", DEFAULT_HISTORY_KEEP).unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(
            error.to_string().contains("does not hash to"),
            "the refusal did not say the copy was not the version: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "approved\n",
            "an edited kept copy reached the live file"
        );
        assert_eq!(
            read_baseline(&agent).unwrap()[0].sha256,
            aerie_core::hash::sha256_hex(b"approved\n")
        );
    }

    #[test]
    fn the_kept_copy_and_the_history_are_private() {
        let temp = data_dir();
        let file = protected(temp.path());
        let agent = temp.path().join("agent");
        let path = file.to_string_lossy().into_owned();
        record(&agent, std::slice::from_ref(&path), DEFAULT_HISTORY_KEEP).unwrap();
        std::fs::write(&file, b"approved\n").unwrap();
        approve(&agent, &path, "approval-1", DEFAULT_HISTORY_KEEP).unwrap();
        let kept = versions(&agent, &path).unwrap();
        for path in [
            history_path(&agent),
            history_dir(&agent).join(&kept[0].sha256),
        ] {
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "{} is readable by others",
                path.display()
            );
        }
    }
}
