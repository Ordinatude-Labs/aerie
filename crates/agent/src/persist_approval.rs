//! The approved-change path of the persistence guard.
//!
//! [`crate::persist`] reverts every change, which is safe and unusable. ADR 0018 adds the one
//! way out: a grant from the hub, bound to a path and to the SHA-256 of the content that was
//! live when the owner approved it, single use, and verified against the key this machine
//! pinned at enrolment. A change with such a grant becomes the new baseline; every other change
//! is put back.
//!
//! # Why the grant names a hash and not a path
//!
//! A grant for a path would allow whatever the file contains when it is next checked, and the
//! owner approved content. The agent computes the action hash of the path and the live hash and
//! looks for a grant with that exact hash, so a file that changed again after the approval does
//! not match and is reverted.
//!
//! # The order of the two steps
//!
//! Approval comes first and the revert second. The other order would put the file back and then
//! baseline the copy that was just restored, which would spend the grant on nothing.

use std::path::Path;

use aerie_core::Result;

use crate::config::AgentConfig;
use crate::persist;

/// What one settlement did, in the order the caller audits it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settled {
    /// The changes a grant covered. Each became the new baseline.
    pub approved: Vec<persist::Change>,
    /// The baselines a grant put back. Each is a kept version that became the baseline again.
    pub rolled_back: Vec<persist::RolledBack>,
    /// The changes that were put back.
    pub reverted: Vec<persist::Change>,
}

impl Settled {
    /// Returns true when nothing changed on either side.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.approved.is_empty() && self.rolled_back.is_empty() && self.reverted.is_empty()
    }
}

/// Returns the audit rows one settlement owes, as an action and its detail.
///
/// The three callers — the watch, the check after a job, and the command — write the same
/// rows, so the shape is decided here and not three times. `approved` names the approval,
/// because the question an auditor asks about a change that was allowed is who allowed it.
///
/// A rollback names the approval, the version it restored, and the version it replaced, and no
/// line of either. The reason it was asked for is on the hub's own row, written when the grant was
/// issued, and the approval identifier is how the two are read together.
#[must_use]
pub fn audit_rows(settled: &Settled) -> Vec<(&'static str, serde_json::Value)> {
    let mut rows = Vec::with_capacity(
        settled.approved.len() + settled.rolled_back.len() + settled.reverted.len(),
    );
    for change in &settled.approved {
        rows.push((
            "persist.approved",
            serde_json::json!({
                "path": change.path,
                "baseline": change.expected,
                "live": change.found,
                "approval_id": change.approved,
                // Line counts and line classes, never a line of the file.
                "summary": change.summary,
            }),
        ));
    }
    for rollback in &settled.rolled_back {
        rows.push((
            "persist.rolled_back",
            serde_json::json!({
                "path": rollback.path,
                "version": rollback.to,
                "replaced": rollback.from,
                "approval_id": rollback.approval_id,
            }),
        ));
    }
    for change in &settled.reverted {
        rows.push((
            "persist.reverted",
            serde_json::json!({
                "path": change.path,
                "expected": change.expected,
                "found": change.found,
                "reverted": change.reverted,
                "problem": change.problem,
            }),
        ));
    }
    rows
}

/// Applies the grants this machine holds, then puts back every change they do not cover.
///
/// A grant that does not verify is not an error: the hub sends every unspent grant for the
/// machine, and most of them are for other paths or for content that has changed again. It is
/// left in place until it expires, because a grant that was refused here may still cover the
/// file after an operator restores it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the baseline or the grant list cannot be
/// read or written, and [`aerie_core::AerieError::Invalid`] when a baseline names a copy that
/// is missing.
pub fn settle(config: &AgentConfig, machine_id: &str, data_dir: &Path) -> Result<Settled> {
    let held = persist::grants(data_dir)?;
    let mut approved = Vec::new();
    if !held.is_empty() {
        for change in persist::scan(data_dir)? {
            if let Some(change) = approve_change(config, machine_id, data_dir, &held, change)? {
                approved.push(change);
            }
        }
    }
    // A grant that names a kept version is a rollback. It is the same signed grant as an
    // approval and it is spent the same way, because a rollback writes the same file: the
    // authorization is content with this SHA-256 may become the protected content of this path,
    // and where those bytes are read from — the live file or the kept copy — is not a difference
    // in privilege. A separate grant kind would be a second verifier for one decision.
    let rolled_back = if held.is_empty() {
        Vec::new()
    } else {
        rollbacks(config, machine_id, data_dir, &held)?
    };
    // Everything a grant did not cover, which now includes every approved path only if
    // the baseline write above failed, and it did not.
    let reverted = persist::check(data_dir)?;
    Ok(Settled {
        approved,
        rolled_back,
        reverted,
    })
}

/// Applies the grant that covers one changed file, if there is one.
///
/// Returns the change with its approval when the grant was spent, and `None` when no
/// grant covers the file, when the grant does not verify, or when it was already used.
fn approve_change(
    config: &AgentConfig,
    machine_id: &str,
    data_dir: &Path,
    held: &[aerie_policy::grant::ApprovalGrant],
    change: persist::Change,
) -> Result<Option<persist::Change>> {
    let Some(found) = change.found.clone() else {
        // A file that is gone has no content to approve. The grant stays and
        // the revert below puts the file back from its copy.
        return Ok(None);
    };
    let argv = aerie_policy::grant::persist_argv(&change.path, &found);
    let covering = held.iter().find(|grant| {
        grant.body.machine_id == machine_id
            && grant.body.action_hash == aerie_policy::grant::action_hash(&argv)
    });
    let Some(grant) = covering else {
        return Ok(None);
    };
    let approval_id = grant.body.approval_id.clone();
    // The signature, the machine, the key, and the expiry are checked here, by
    // the same function a terminal grant goes through. A grant that fails is
    // reverted like any other change.
    if let Err(error) = crate::transport::pty::verify_grant(config, machine_id, &argv, grant) {
        tracing::warn!(%error, path = %change.path, "a persistence grant was refused");
        return Ok(None);
    }
    // The ledger is the machine's own record of a spent grant, so a hub that
    // cannot be reached does not let the same grant be used twice.
    if crate::transport::pty::grant_used(config, &approval_id)? {
        return Ok(None);
    }
    persist::approve(
        data_dir,
        &change.path,
        &approval_id,
        config.persist.history_keep,
    )?;
    crate::transport::pty::record_grant(config, &approval_id)?;
    persist::forget_grant(data_dir, &approval_id)?;
    Ok(Some(persist::Change {
        approved: Some(approval_id),
        ..change
    }))
}

/// Spends every grant that names a kept version of a protected file.
fn rollbacks(
    config: &AgentConfig,
    machine_id: &str,
    data_dir: &Path,
    held: &[aerie_policy::grant::ApprovalGrant],
) -> Result<Vec<persist::RolledBack>> {
    let mut rolled_back = Vec::new();
    // The candidates exist so a grant can be matched without reversing its action hash: a
    // granted hash is that of a version this machine keeps, and the path comes with it.
    let mut candidates: Vec<(String, String)> = Vec::new();
    for entry in persist::read_baseline(data_dir)? {
        for version in persist::versions(data_dir, &entry.path)? {
            candidates.push((entry.path.clone(), version.sha256));
        }
    }
    for grant in held {
        if let Some(done) = rollback_grant(config, machine_id, data_dir, grant, &candidates)? {
            rolled_back.push(done);
        }
    }
    Ok(rolled_back)
}

/// Spends one rollback grant, returning the change it made.
///
/// A refused rollback is logged and the grant is left alone: the baseline is untouched,
/// so the client that asked still has its approval and the next check is the guard's own.
fn rollback_grant(
    config: &AgentConfig,
    machine_id: &str,
    data_dir: &Path,
    grant: &aerie_policy::grant::ApprovalGrant,
    candidates: &[(String, String)],
) -> Result<Option<persist::RolledBack>> {
    let approval_id = grant.body.approval_id.clone();
    let Some((path, version)) = candidates.iter().find(|(path, version)| {
        let argv = aerie_policy::grant::persist_argv(path, version);
        grant.body.machine_id == machine_id
            && grant.body.action_hash == aerie_policy::grant::action_hash(&argv)
    }) else {
        return Ok(None);
    };
    let argv = aerie_policy::grant::persist_argv(path, version);
    if let Err(error) = crate::transport::pty::verify_grant(config, machine_id, &argv, grant) {
        tracing::warn!(%error, path = %path, "a persistence rollback grant was refused");
        return Ok(None);
    }
    if crate::transport::pty::grant_used(config, &approval_id)? {
        return Ok(None);
    }
    match persist::rollback(
        data_dir,
        path,
        version,
        &approval_id,
        config.persist.history_keep,
    ) {
        Ok(Some(done)) => {
            crate::transport::pty::record_grant(config, &approval_id)?;
            persist::forget_grant(data_dir, &approval_id)?;
            Ok(Some(done))
        }
        Ok(None) => Ok(None),
        Err(error) => {
            tracing::warn!(%error, path = %path, version = %version, "a rollback was refused");
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_approved_row_records_the_summary_and_no_content() {
        let change = persist::Change {
            path: "/etc/ssh/authorized_keys".to_owned(),
            expected: "aa".repeat(32),
            found: Some("bb".repeat(32)),
            reverted: false,
            problem: None,
            approved: Some("approval-1".to_owned()),
            summary: Some(aerie_core::persist::summarize(
                b"ssh-ed25519 AAAA owner\n",
                Some(b"ssh-ed25519 AAAA owner\nssh-ed25519 SECRETKEY intruder\n"),
            )),
        };
        let settled = Settled {
            approved: vec![change],
            rolled_back: Vec::new(),
            reverted: Vec::new(),
        };
        let rows = audit_rows(&settled);
        let (action, detail) = &rows[0];
        assert_eq!(*action, "persist.approved");
        let text = detail.to_string();
        assert!(text.contains("added_lines"), "{text}");
        assert!(!text.contains("SECRETKEY"), "{text}");
        assert!(!text.contains("ssh-ed25519"), "{text}");
    }

    use aerie_core::Nonce;
    use aerie_policy::grant::{ApprovalGrant, GrantBody};
    use ed25519_dalek::SigningKey;

    fn config_with_key(dir: &Path, key: &SigningKey, key_id: &str) -> AgentConfig {
        let config = AgentConfig {
            data_dir: Some(dir.to_path_buf()),
            ..AgentConfig::default()
        };
        let pinned = crate::pinned::PinnedKey {
            key_id: key_id.to_owned(),
            public_key: aerie_core::hash::hex_encode(&key.verifying_key().to_bytes()),
        };
        crate::pinned::save(dir, &pinned).unwrap();
        config
    }

    fn grant(key: &SigningKey, key_id: &str, path: &str, live: &str) -> ApprovalGrant {
        let body = GrantBody {
            approval_id: "a-1".to_owned(),
            machine_id: "m-1".to_owned(),
            action_hash: aerie_policy::grant::action_hash(&aerie_policy::grant::persist_argv(
                path, live,
            )),
            approver_user_id: aerie_core::UserId::new(),
            nonce: Nonce::new(),
            expires_at: aerie_core::now_unix() + 600,
            single_use: true,
        };
        ApprovalGrant::sign(key, key_id, body).unwrap()
    }

    fn protected(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("data");
        std::fs::create_dir_all(&path).unwrap();
        let file = dir.join("authorized_keys");
        std::fs::write(&file, b"ssh-ed25519 AAAA owner\n").unwrap();
        file
    }

    #[test]
    fn a_grant_bound_to_the_live_hash_lets_the_change_stand() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA colleague\n").unwrap();

        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        let live = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA colleague\n");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &live)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert_eq!(settled.approved.len(), 1);
        assert!(
            settled.reverted.is_empty(),
            "an approved file is not reverted"
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            b"ssh-ed25519 AAAA colleague\n",
            "the approved content must stay"
        );
        // The grant is spent: the ledger names it and the grant list no longer holds it.
        assert!(crate::transport::pty::grant_used(&config, "a-1").unwrap());
        assert!(persist::grants(&data).unwrap().is_empty());
        // And the next check finds nothing, because the baseline moved with the file.
        assert!(persist::scan(&data).unwrap().is_empty());
    }

    #[test]
    fn a_grant_for_another_hash_is_refused_and_the_change_reverted() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA intruder\n").unwrap();

        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        // The grant names the content that was live before the edit.
        let stale = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA owner\n");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &stale)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.approved.is_empty());
        assert_eq!(settled.reverted.len(), 1);
        assert!(settled.reverted[0].reverted);
        assert_eq!(
            std::fs::read(&file).unwrap(),
            b"ssh-ed25519 AAAA owner\n",
            "a grant for other content approves nothing"
        );
        // The refused grant is kept until it expires, so a restore can still use it.
        assert_eq!(persist::grants(&data).unwrap().len(), 1);
    }

    #[test]
    fn a_grant_signed_by_another_key_approves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA intruder\n").unwrap();

        let pinned = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let forged = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &pinned, "key-1");
        let live = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA intruder\n");
        persist::add_grants(
            &data,
            &[grant(&forged, "key-1", &file.display().to_string(), &live)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.approved.is_empty());
        assert_eq!(settled.reverted.len(), 1);
        assert_eq!(std::fs::read(&file).unwrap(), b"ssh-ed25519 AAAA owner\n");
    }

    #[test]
    fn a_grant_for_another_machine_approves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA colleague\n").unwrap();

        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        let live = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA colleague\n");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &live)],
        )
        .unwrap();

        let settled = settle(&config, "m-2", &data).unwrap();
        assert!(settled.approved.is_empty(), "a grant names one machine");
        assert_eq!(settled.reverted.len(), 1);
    }

    #[test]
    fn a_grant_that_was_already_spent_approves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA colleague\n").unwrap();

        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        let live = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA colleague\n");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &live)],
        )
        .unwrap();
        assert_eq!(settle(&config, "m-1", &data).unwrap().approved.len(), 1);

        // The same file is changed again and the grant is put back by hand, which is
        // what a hub that resends its list would do. The ledger still refuses it.
        std::fs::write(&file, b"ssh-ed25519 AAAA colleague\n").unwrap();
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &live)],
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA intruder\n").unwrap();
        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.approved.is_empty(), "a spent grant is spent");
        assert_eq!(settled.reverted.len(), 1);
    }

    #[test]
    fn no_grants_leaves_the_guard_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA intruder\n").unwrap();
        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.approved.is_empty());
        assert_eq!(settled.reverted.len(), 1);
    }

    /// Records a baseline, approves a change, and returns the hash of the baseline the approval
    /// replaced — the version a rollback would name.
    fn approved_once(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, String, SigningKey) {
        let file = protected(dir.join("data").as_path());
        let data = dir.join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        let previous = persist::read_baseline(&data).unwrap()[0].sha256.clone();
        std::fs::write(&file, b"ssh-ed25519 AAAA approved\n").unwrap();
        persist::approve(&data, &file.display().to_string(), "approval-1", 10).unwrap();
        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        (file, data, previous, key)
    }

    #[test]
    fn a_rollback_grant_restores_the_previous_copy_and_audits_without_content() {
        let dir = tempfile::tempdir().unwrap();
        let (file, data, previous, key) = approved_once(dir.path());
        // The file changed again with nothing to approve it; the rollback is a decision about the
        // baseline and not about this edit, and the edit is discarded with the baseline.
        std::fs::write(&file, b"ssh-ed25519 DDDD unapproved\n").unwrap();
        let config = config_with_key(&data, &key, "key-1");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &previous)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert_eq!(settled.rolled_back.len(), 1, "the version was not restored");
        assert!(settled.approved.is_empty(), "a rollback is not an approval");
        assert!(settled.reverted.is_empty(), "the rollback settled the file");
        assert_eq!(
            std::fs::read(&file).unwrap(),
            b"ssh-ed25519 AAAA owner\n",
            "the kept copy was not written back"
        );
        assert_eq!(
            persist::read_baseline(&data).unwrap()[0].sha256,
            previous,
            "the restored content did not become the baseline"
        );
        // The rollback grant is spent exactly like an approval.
        assert!(crate::transport::pty::grant_used(&config, "a-1").unwrap());
        assert!(persist::grants(&data).unwrap().is_empty());
        // The approved content it replaced is kept, so the rollback can be rolled back.
        let kept = persist::versions(&data, &file.display().to_string()).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].replaced_by, "a-1");

        // The audit row names the approval and the version, and no line of either file.
        let rows = audit_rows(&settled);
        let (action, detail) = rows
            .iter()
            .find(|(action, _)| *action == "persist.rolled_back")
            .expect("a rollback owes an audit row");
        assert_eq!(*action, "persist.rolled_back");
        let text = detail.to_string();
        assert!(text.contains("a-1"), "{text}");
        assert!(text.contains(&previous), "{text}");
        assert!(!text.contains("ssh-ed25519"), "{text}");
        assert!(!text.contains("AAAA"), "{text}");
    }

    #[test]
    fn a_rollback_grant_for_a_version_this_machine_does_not_keep_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = protected(dir.path().join("data").as_path());
        let data = dir.path().join("data");
        persist::record(
            &data,
            &[file.display().to_string()],
            persist::DEFAULT_HISTORY_KEEP,
        )
        .unwrap();
        std::fs::write(&file, b"ssh-ed25519 AAAA intruder\n").unwrap();
        let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
        let config = config_with_key(&data, &key, "key-1");
        // No approval has ever replaced this path's baseline, so there is no kept version and
        // nothing to restore. The grant covers no file and the change is put back.
        let never = aerie_core::hash::sha256_hex(b"a change nobody approved\n");
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &never)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.rolled_back.is_empty());
        assert!(settled.approved.is_empty());
        assert_eq!(settled.reverted.len(), 1);
        assert_eq!(std::fs::read(&file).unwrap(), b"ssh-ed25519 AAAA owner\n");
        // The grant is not spent, because it did not do anything: it expires like any other.
        assert!(!crate::transport::pty::grant_used(&config, "a-1").unwrap());
    }

    #[test]
    fn a_rollback_grant_naming_an_edited_kept_copy_is_refused_and_the_guard_still_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (file, data, previous, key) = approved_once(dir.path());
        let config = config_with_key(&data, &key, "key-1");
        // A kept copy that can be edited is not a history, and this is the one reader that would
        // write an edited copy over a live file.
        std::fs::write(
            persist::history_dir(&data).join(&previous),
            b"ssh-ed25519 EVIL\n",
        )
        .unwrap();
        persist::add_grants(
            &data,
            &[grant(&key, "key-1", &file.display().to_string(), &previous)],
        )
        .unwrap();

        let settled = settle(&config, "m-1", &data).unwrap();
        assert!(settled.rolled_back.is_empty(), "an edited copy was used");
        assert_eq!(
            std::fs::read(&file).unwrap(),
            b"ssh-ed25519 AAAA approved\n",
            "an edited kept copy reached the live file"
        );
        // The refusal is not fatal: the guard's own check ran and found the baseline in place.
        assert!(settled.reverted.is_empty());
    }
}
