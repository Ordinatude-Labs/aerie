//! The hub's index of persistence approvals and the report the agent sent.
//!
//! ADR 0018 approves a persistence change by path and by the SHA-256 of the content that was
//! live when the approval was issued. The approval itself is an ordinary row in `approvals`,
//! signed with the hub key; this module holds the two facts that the hub cannot read back
//! from a signature:
//!
//! * `persist_pending` is the last report from each machine. A pending change is something an
//!   operator has to see before approving it, and the agent is the only side that can read the
//!   file.
//! * `persist_grants` names which `approvals` rows are persistence approvals, the path and the
//!   hash they cover, and when they stop being valid. A grant carries an opaque action hash in
//!   its signed body, and "which of these grants is for persistence" is not a question a
//!   signature can answer.
//!
//! Both tables are the hub's own: the agent never reads them. It receives the signed grant and
//! verifies it with the key it pinned, which is the only fact a compromise of this database
//! cannot change.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One change as the agent reported it: path, baseline hash, live hash, and summary.
pub type Reported = (
    String,
    Option<String>,
    Option<String>,
    Option<aerie_core::persist::Summary>,
);

/// One protected file whose live content differs from the baseline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pending {
    /// The absolute path on the machine.
    pub path: String,
    /// The hash the machine recorded as protected, when it had an entry.
    pub baseline_hash: Option<String>,
    /// The hash of the live content. `None` means the file is gone.
    pub live_hash: Option<String>,
    /// A bounded description of the change that holds no content, when the agent sent one.
    pub summary: Option<aerie_core::persist::Summary>,
    /// When the agent reported it, in Unix seconds.
    pub reported_at: i64,
}

/// One persistence approval, as the hub indexed it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Grant {
    /// The row in `approvals`.
    pub approval_id: String,
    /// The machine the approval names.
    pub machine_id: String,
    /// The path the approval covers.
    pub path: String,
    /// The hash of the content the approval covers.
    pub live_hash: String,
    /// When it was issued, in Unix seconds.
    pub issued_at: i64,
    /// When it stops being valid, in Unix seconds.
    pub expires_at: i64,
}

/// Replaces the report for one machine.
///
/// The report is a snapshot and not a log: a path that no longer differs is removed, because a
/// listing that showed a change that was already settled would teach an operator to approve
/// without reading. Each row carries the time of this report, so a staleness check is one
/// comparison.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn record_report(
    pool: &AnyPool,
    machine_id: &str,
    pending: &[Reported],
) -> Result<usize> {
    let reported_at = now_unix();
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM persist_pending WHERE machine_id = $1")
        .bind(machine_id)
        .execute(&mut *transaction)
        .await?;
    for (path, baseline_hash, live_hash, summary) in pending {
        // The summary is one value with one writer and one reader, so it is stored as its JSON
        // and never as a set of columns that would have to move together.
        let summary = summary
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| {
                AerieError::Internal(format!("render the persistence summary: {error}"))
            })?;
        sqlx::query(
            "INSERT INTO persist_pending (machine_id, path, baseline_hash, live_hash, \
             summary, reported_at) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(machine_id)
        .bind(path)
        .bind(baseline_hash)
        .bind(live_hash)
        .bind(&summary)
        .bind(reported_at)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(pending.len())
}

/// Returns the last report for one machine, oldest path first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn pending(pool: &AnyPool, machine_id: &str) -> Result<Vec<Pending>> {
    let rows = sqlx::query(
        "SELECT path, baseline_hash, live_hash, summary, reported_at FROM persist_pending \
         WHERE machine_id = $1 ORDER BY path",
    )
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            // A summary that this build cannot read is no summary, and not an error: the hash
            // is what an approval is bound to, and the report is a hint.
            let summary: Option<String> = row.get("summary");
            Pending {
                path: row.get("path"),
                baseline_hash: row.get("baseline_hash"),
                live_hash: row.get("live_hash"),
                summary: summary.and_then(|text| serde_json::from_str(&text).ok()),
                reported_at: row.get("reported_at"),
            }
        })
        .collect())
}

/// Returns every machine's last report, as `(machine, one change)`.
///
/// The window draws this beside the approvals and the secret requests, so an owner can see a
/// change waiting for them without naming a machine first. There is one row per changed path; a
/// machine whose files all match its baseline has no row at all.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn all_pending(pool: &AnyPool) -> Result<Vec<(String, Pending)>> {
    let rows = sqlx::query(
        "SELECT machine_id, path, baseline_hash, live_hash, summary, reported_at \
         FROM persist_pending ORDER BY machine_id, path",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let summary: Option<String> = row.get("summary");
            (
                row.get::<String, _>("machine_id"),
                Pending {
                    path: row.get("path"),
                    baseline_hash: row.get("baseline_hash"),
                    live_hash: row.get("live_hash"),
                    summary: summary.and_then(|text| serde_json::from_str(&text).ok()),
                    reported_at: row.get("reported_at"),
                },
            )
        })
        .collect())
}

/// Returns one reported change, so an approval can name the hash the machine sent.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn reported(pool: &AnyPool, machine_id: &str, path: &str) -> Result<Option<Pending>> {
    Ok(pending(pool, machine_id)
        .await?
        .into_iter()
        .find(|entry| entry.path == path))
}

/// Records that one approval row is a persistence approval for this path and hash.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn record_grant(
    pool: &AnyPool,
    approval_id: &str,
    machine_id: &str,
    path: &str,
    live_hash: &str,
    expires_at: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO persist_grants (approval_id, machine_id, path, live_hash, issued_at, \
         expires_at) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(approval_id)
    .bind(machine_id)
    .bind(path)
    .bind(live_hash)
    .bind(now_unix())
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the unspent persistence grants a machine may still use.
///
/// A grant is unspent when the approval row behind it has no `consumed_at`, and live when its
/// expiry is in the future. Both facts are read from `approvals`, because a consumption that
/// happened in another process is the fact this query has to see.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn usable(pool: &AnyPool, machine_id: &str) -> Result<Vec<Grant>> {
    let rows = sqlx::query(
        "SELECT g.approval_id, g.machine_id, g.path, g.live_hash, g.issued_at, g.expires_at \
         FROM persist_grants g JOIN approvals a ON a.id = g.approval_id \
         WHERE g.machine_id = $1 AND a.consumed_at IS NULL AND g.expires_at > $2 \
         ORDER BY g.issued_at",
    )
    .bind(machine_id)
    .bind(now_unix())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Grant {
            approval_id: row.get("approval_id"),
            machine_id: row.get("machine_id"),
            path: row.get("path"),
            live_hash: row.get("live_hash"),
            issued_at: row.get("issued_at"),
            expires_at: row.get("expires_at"),
        })
        .collect())
}

/// Returns every persistence grant for one machine, spent or not.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn list(pool: &AnyPool, machine_id: &str) -> Result<Vec<Grant>> {
    let rows = sqlx::query(
        "SELECT approval_id, machine_id, path, live_hash, issued_at, expires_at \
         FROM persist_grants WHERE machine_id = $1 ORDER BY issued_at",
    )
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Grant {
            approval_id: row.get("approval_id"),
            machine_id: row.get("machine_id"),
            path: row.get("path"),
            live_hash: row.get("live_hash"),
            issued_at: row.get("issued_at"),
            expires_at: row.get("expires_at"),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    fn change(
        path: &str,
        baseline: Option<&str>,
        live: Option<&str>,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Option<aerie_core::persist::Summary>,
    ) {
        (
            path.to_owned(),
            baseline.map(str::to_owned),
            live.map(str::to_owned),
            None,
        )
    }

    fn described(
        path: &str,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Option<aerie_core::persist::Summary>,
    ) {
        let summary =
            aerie_core::persist::summarize(b"# keys\n", Some(b"# keys\nssh-ed25519 AAAA\n"));
        (
            path.to_owned(),
            Some("aa".to_owned()),
            Some("bb".to_owned()),
            Some(summary),
        )
    }

    #[tokio::test]
    async fn every_machines_report_reads_as_one_list() {
        let store = store().await;
        record_report(
            store.pool(),
            "m-1",
            &[change("/etc/a", Some("aa"), Some("bb"))],
        )
        .await
        .unwrap();
        record_report(
            store.pool(),
            "m-2",
            &[change("/etc/b", Some("cc"), Some("dd"))],
        )
        .await
        .unwrap();
        let rows = all_pending(store.pool()).await.unwrap();
        let named: Vec<(String, String)> = rows
            .into_iter()
            .map(|(machine, row)| (machine, row.path))
            .collect();
        assert_eq!(
            named,
            [
                ("m-1".to_owned(), "/etc/a".to_owned()),
                ("m-2".to_owned(), "/etc/b".to_owned())
            ]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_summary_is_stored_and_read_back_without_its_content() {
        let store = store().await;
        record_report(
            store.pool(),
            "m-1",
            &[described("/etc/ssh/authorized_keys")],
        )
        .await
        .unwrap();
        let row = &pending(store.pool(), "m-1").await.unwrap()[0];
        let summary = row.summary.as_ref().expect("the summary is stored");
        assert_eq!(summary.added_lines, 1);
        assert_eq!(summary.added.code, 1);
        let text = summary.describe();
        assert!(!text.contains("ssh-ed25519"), "{text}");

        // A report that carries none reads back as none, which is what an older agent sends.
        record_report(
            store.pool(),
            "m-1",
            &[change("/etc/cron.d/x", Some("cc"), Some("dd"))],
        )
        .await
        .unwrap();
        assert!(
            pending(store.pool(), "m-1").await.unwrap()[0]
                .summary
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_report_replaces_the_previous_one() {
        let store = store().await;
        record_report(
            store.pool(),
            "m-1",
            &[
                change("/etc/ssh/sshd_config", Some("aa"), Some("bb")),
                change("/etc/cron.d/x", None, None),
            ],
        )
        .await
        .unwrap();
        let first = pending(store.pool(), "m-1").await.unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].path, "/etc/cron.d/x");
        assert!(first[0].live_hash.is_none(), "a missing file has no hash");

        // The second report says the first path was settled and the second still differs.
        record_report(
            store.pool(),
            "m-1",
            &[change("/etc/cron.d/x", Some("cc"), Some("dd"))],
        )
        .await
        .unwrap();
        let second = pending(store.pool(), "m-1").await.unwrap();
        assert_eq!(second.len(), 1, "a settled change must leave the report");
        assert_eq!(second[0].live_hash.as_deref(), Some("dd"));

        // A machine's report does not touch another machine's.
        record_report(
            store.pool(),
            "m-2",
            &[change("/etc/shadow", Some("1"), Some("2"))],
        )
        .await
        .unwrap();
        assert_eq!(pending(store.pool(), "m-1").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_empty_report_clears_the_machine() {
        let store = store().await;
        record_report(
            store.pool(),
            "m-1",
            &[change("/etc/ssh/sshd_config", Some("aa"), Some("bb"))],
        )
        .await
        .unwrap();
        record_report(store.pool(), "m-1", &[]).await.unwrap();
        assert!(pending(store.pool(), "m-1").await.unwrap().is_empty());
        assert!(
            reported(store.pool(), "m-1", "/etc/ssh/sshd_config")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_grant_is_usable_until_its_approval_is_spent_or_it_expires() {
        let store = store().await;
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        let owner = crate::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let master = crate::MasterKey::from_bytes([7u8; 32]);
        let approval = crate::approvals::issue(store.pool(), &master, "m-1", "hash-1", &owner, 600)
            .await
            .unwrap();
        record_grant(
            store.pool(),
            &approval,
            "m-1",
            "/etc/ssh/sshd_config",
            "bb",
            now_unix() + 600,
        )
        .await
        .unwrap();
        let usable_grants = usable(store.pool(), "m-1").await.unwrap();
        assert_eq!(usable_grants.len(), 1);
        assert_eq!(usable_grants[0].path, "/etc/ssh/sshd_config");
        assert_eq!(usable_grants[0].live_hash, "bb");
        // Another machine sees none of it.
        assert!(usable(store.pool(), "m-2").await.unwrap().is_empty());

        crate::approvals::consume(store.pool(), &approval)
            .await
            .unwrap();
        assert!(
            usable(store.pool(), "m-1").await.unwrap().is_empty(),
            "a spent approval must not be offered again"
        );
        // The spent grant stays in the listing, so an operator can see what was approved.
        assert_eq!(list(store.pool(), "m-1").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_expired_grant_is_not_offered() {
        let store = store().await;
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        let owner = crate::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let master = crate::MasterKey::from_bytes([7u8; 32]);
        let approval = crate::approvals::issue(store.pool(), &master, "m-1", "hash-1", &owner, 600)
            .await
            .unwrap();
        record_grant(
            store.pool(),
            &approval,
            "m-1",
            "/etc/shadow",
            "bb",
            now_unix() - 1,
        )
        .await
        .unwrap();
        assert!(usable(store.pool(), "m-1").await.unwrap().is_empty());
        assert_eq!(list(store.pool(), "m-1").await.unwrap().len(), 1);
    }
}
