//! The append-only audit log with a SHA-256 hash chain.
//!
//! Each row holds the hash of the row before it. A change to any row breaks the
//! chain at that row, and [`verify_chain`] reports the first broken row.
//!
//! The table rejects `UPDATE` and `DELETE` with a trigger. The trigger is a
//! guard, not the detection: an attacker with database access can drop it. The
//! chain is the detection.

use aerie_core::{AerieError, Result, hash, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyPool, Row};

/// One audit row, as an export carries it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRow {
    /// The row identifier. Rows are numbered in order.
    pub id: i64,
    /// When the row was written, in Unix seconds.
    pub ts: i64,
    /// Who asked, when a person asked.
    pub actor_user_id: Option<String>,
    /// The machine, when the action belongs to one.
    pub machine_id: Option<String>,
    /// The action name.
    pub action: String,
    /// The detail, as the JSON text that the chain hashes.
    pub detail_json: String,
    /// The hash of the row before this one.
    pub prev_hash: String,
    /// The hash of this row.
    pub hash: String,
}

/// Reads the audit rows after one identifier, in order.
///
/// `after` is exclusive, so a caller that exports repeatedly passes the last
/// identifier of the previous export and never writes a row twice.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `limit` is outside `1..=100_000`, and a
/// storage error when the query fails.
pub async fn rows_after(pool: &AnyPool, after: i64, limit: i64) -> Result<Vec<AuditRow>> {
    if !(1..=100_000).contains(&limit) {
        return Err(AerieError::Invalid(format!(
            "a read of {limit} audit rows is outside 1..=100000"
        )));
    }
    let rows = sqlx::query(
        "SELECT id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash \
         FROM audit_events WHERE id > $1 ORDER BY id ASC LIMIT $2",
    )
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(AuditRow {
            id: row.try_get("id")?,
            ts: row.try_get("ts")?,
            actor_user_id: row.try_get("actor_user_id")?,
            machine_id: row.try_get("machine_id")?,
            action: row.try_get("action")?,
            detail_json: row.try_get("detail_json")?,
            prev_hash: row.try_get("prev_hash")?,
            hash: row.try_get("hash")?,
        });
    }
    Ok(out)
}

/// Checks the chain of a list of rows.
///
/// The first row must link to the hash the caller expects, which is the genesis
/// hash for a full export and the last hash of the previous one for a partial
/// export.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a detail is not JSON or a hash does not
/// match.
pub fn check_rows(rows: &[AuditRow], expected_prev: &str) -> Result<()> {
    let mut expected = expected_prev.to_owned();
    for row in rows {
        let detail: Value = serde_json::from_str(&row.detail_json).map_err(|e| {
            AerieError::Storage(format!(
                "audit row {} holds invalid detail JSON: {e}",
                row.id
            ))
        })?;
        let recomputed = row_hash(
            row.id,
            row.ts,
            row.actor_user_id.as_deref(),
            row.machine_id.as_deref(),
            &row.action,
            &detail,
            &row.prev_hash,
        )?;
        if row.prev_hash != expected {
            return Err(AerieError::Storage(format!(
                "audit row {} does not link to the row before it",
                row.id
            )));
        }
        if recomputed != row.hash {
            return Err(AerieError::Storage(format!(
                "audit row {} does not match its own hash",
                row.id
            )));
        }
        expected.clone_from(&row.hash);
    }
    Ok(())
}

/// The result of a chain check.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditVerification {
    /// The number of rows that were checked.
    pub count: i64,
    /// True when every row matches its hash and links to the row before it.
    pub ok: bool,
    /// The identifier of the first bad row.
    pub first_bad_id: Option<i64>,
    /// The hash of the last row.
    pub head_hash: String,
}

/// The advisory lock that serialises appends on PostgreSQL.
///
/// Any constant works as long as every writer uses the same one. It spells `aer`
/// in ASCII.
const APPEND_LOCK: i64 = 0x6165_7269;

/// Appends one audit row and returns its hash.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails, and
/// [`AerieError::Invalid`] when the detail cannot be written as JSON.
pub async fn append_audit(
    pool: &AnyPool,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
) -> Result<String> {
    if action.is_empty() {
        return Err(AerieError::Invalid("empty audit action".to_owned()));
    }
    // The chain is read and then written, so the transaction takes the write lock
    // first. A deferred transaction reads a snapshot and upgrades on the insert,
    // and SQLite refuses that upgrade with "database is locked" the moment another
    // process commits in between — a failure the busy timeout does not retry. The
    // hub's serving process and its command line are two writers, so this is not a
    // theoretical race.
    use sqlx::Connection as _;
    let mut conn = pool.acquire().await?;
    let mut tx = match crate::pool::dialect() {
        crate::pool::Dialect::Sqlite => conn.begin_with("BEGIN IMMEDIATE").await?,
        crate::pool::Dialect::Postgres => {
            // PostgreSQL has no `BEGIN IMMEDIATE`, and a transaction that reads
            // the head and then inserts has to be serialised against another
            // writer or two rows claim one identifier. An advisory lock is the
            // same guarantee: taken for the transaction, released at the commit.
            let mut tx = conn.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(APPEND_LOCK)
                .execute(&mut *tx)
                .await?;
            tx
        }
    };
    let head: Option<(i64, String)> =
        sqlx::query_as("SELECT id, hash FROM audit_events ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    let (next_id, prev_hash) = match head {
        Some((id, head_hash)) => (id + 1, head_hash),
        None => (1, hash::genesis_hash()),
    };
    let ts = now_unix();
    let detail_json = serde_json::to_string(detail)
        .map_err(|e| AerieError::Invalid(format!("audit detail: {e}")))?;
    let row_hash = row_hash(
        next_id,
        ts,
        actor_user_id,
        machine_id,
        action,
        detail,
        &prev_hash,
    )?;
    sqlx::query(
        "INSERT INTO audit_events (id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(next_id)
    .bind(ts)
    .bind(actor_user_id)
    .bind(machine_id)
    .bind(action)
    .bind(detail_json)
    .bind(&prev_hash)
    .bind(&row_hash)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row_hash)
}

/// Verifies the chain from the first row to the last.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn verify_chain(pool: &AnyPool) -> Result<AuditVerification> {
    let rows = sqlx::query(
        "SELECT id, ts, actor_user_id, machine_id, action, detail_json, prev_hash, hash \
         FROM audit_events ORDER BY id ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut expected_prev = hash::genesis_hash();
    let mut first_bad_id = None;
    let mut head_hash = expected_prev.clone();
    let mut count = 0i64;

    for row in &rows {
        count += 1;
        let id: i64 = row.try_get("id")?;
        let ts: i64 = row.try_get("ts")?;
        let actor: Option<String> = row.try_get("actor_user_id")?;
        let machine: Option<String> = row.try_get("machine_id")?;
        let action: String = row.try_get("action")?;
        let detail_json: String = row.try_get("detail_json")?;
        let prev_hash: String = row.try_get("prev_hash")?;
        let stored_hash: String = row.try_get("hash")?;

        let detail: Value = serde_json::from_str(&detail_json).map_err(|e| {
            AerieError::Storage(format!("audit row {id} holds invalid detail JSON: {e}"))
        })?;
        let recomputed = row_hash(
            id,
            ts,
            actor.as_deref(),
            machine.as_deref(),
            &action,
            &detail,
            &prev_hash,
        )?;

        if (prev_hash != expected_prev || recomputed != stored_hash) && first_bad_id.is_none() {
            first_bad_id = Some(id);
        }
        expected_prev = stored_hash.clone();
        head_hash = stored_hash;
    }

    Ok(AuditVerification {
        count,
        ok: first_bad_id.is_none(),
        first_bad_id,
        head_hash,
    })
}

fn row_hash(
    id: i64,
    ts: i64,
    actor_user_id: Option<&str>,
    machine_id: Option<&str>,
    action: &str,
    detail: &Value,
    prev_hash: &str,
) -> Result<String> {
    aerie_core::canonical::canonical_sha256_hex(&json!({
        "id": id,
        "ts": ts,
        "actor_user_id": actor_user_id,
        "machine_id": machine_id,
        "action": action,
        "detail": detail,
        "prev_hash": prev_hash,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    #[tokio::test]
    async fn concurrent_appends_from_two_pools_keep_one_chain() {
        // The hub's serving process and its command line are two writers on one
        // file. A deferred transaction reads the chain head and then upgrades to a
        // write, and SQLite refuses that upgrade the moment the other writer
        // commits in between — "database is locked", which the busy timeout does
        // not retry. `BEGIN IMMEDIATE` takes the lock first, so the second writer
        // waits instead of failing.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aerie.db");
        let first = Store::open(&path).await.unwrap();
        let second = Store::open(&path).await.unwrap();

        let mut tasks = Vec::new();
        for writer in 0..2 {
            let pool = if writer == 0 {
                first.pool().clone()
            } else {
                second.pool().clone()
            };
            for index in 0..8 {
                let pool = pool.clone();
                tasks.push(tokio::spawn(async move {
                    append_audit(&pool, None, None, "test.append", &json!({"n": index})).await
                }));
            }
        }
        for task in tasks {
            task.await.unwrap().expect("every append must land");
        }

        let report = verify_chain(first.pool()).await.unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.count, 16, "every row is in the chain");
        first.close().await;
        second.close().await;
    }

    #[tokio::test]
    async fn appends_a_linked_chain() {
        let store = Store::open_memory().await.unwrap();
        let first = append_audit(
            store.pool(),
            Some("u1"),
            None,
            "setup.complete",
            &json!({"step": "owner"}),
        )
        .await
        .unwrap();
        let second = append_audit(store.pool(), None, Some("m1"), "job.start", &json!({}))
            .await
            .unwrap();
        assert_ne!(first, second);
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        assert_eq!(report.count, 2);
        assert_eq!(report.head_hash, second);
        store.close().await;
    }

    #[tokio::test]
    async fn empty_chain_verifies() {
        let store = Store::open_memory().await.unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        assert_eq!(report.count, 0);
        assert_eq!(report.head_hash, aerie_core::hash::genesis_hash());
        store.close().await;
    }

    #[tokio::test]
    async fn tampering_is_detected() {
        let store = Store::open_memory().await.unwrap();
        append_audit(store.pool(), None, None, "a", &json!({"x": 1}))
            .await
            .unwrap();
        append_audit(store.pool(), None, None, "b", &json!({"x": 2}))
            .await
            .unwrap();
        // An attacker with database access can drop the guard trigger.
        sqlx::query("DROP TRIGGER audit_events_no_update")
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE audit_events SET detail_json = '{\"x\":9}' WHERE id = 1")
            .execute(store.pool())
            .await
            .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(1));
        store.close().await;
    }

    #[tokio::test]
    async fn update_and_delete_are_refused() {
        let store = Store::open_memory().await.unwrap();
        append_audit(store.pool(), None, None, "a", &json!({}))
            .await
            .unwrap();
        assert!(
            sqlx::query("UPDATE audit_events SET action = 'b' WHERE id = 1")
                .execute(store.pool())
                .await
                .is_err()
        );
        assert!(
            sqlx::query("DELETE FROM audit_events WHERE id = 1")
                .execute(store.pool())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn empty_action_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(
            append_audit(store.pool(), None, None, "", &json!({}))
                .await
                .is_err()
        );
        store.close().await;
    }
}
