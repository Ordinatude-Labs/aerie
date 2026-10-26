//! Per-action approvals.
//!
//! An approval is a grant for one exact action on one machine. The action hash
//! covers the argument vector, so a grant for one command never allows another
//! command. A grant is single use: [`consume`] marks it, and a second attempt
//! fails.
//!
//! # Signature
//!
//! The schema has a `signature` column. The intended value is a hex
//! HMAC-SHA256 over `(id, machine_id, action_hash, expires_at)` with a key
//! derived from the master key. This workspace has no HMAC primitive and this
//! crate may not add a dependency, so [`issue`] stores the empty string when
//! the caller has no signature. An empty string means unsigned. No reader may
//! treat an empty string as a valid signature.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

use crate::jobs::NewJob;

/// The state of an approval, as a report shows it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalState {
    /// Usable now.
    Pending,
    /// Already used.
    Consumed,
    /// Past its expiry.
    Expired,
}

impl ApprovalState {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Consumed => "consumed",
            Self::Expired => "expired",
        }
    }
}

/// One approval row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalRow {
    /// The approval identifier.
    pub id: String,
    /// The machine that may run the action.
    pub machine_id: String,
    /// The SHA-256 of the action, in hex.
    pub action_hash: String,
    /// The user who approved it.
    pub approver: String,
    /// When it was issued, in Unix seconds.
    pub issued_at: i64,
    /// When it stops being valid, in Unix seconds.
    pub expires_at: i64,
    /// When it was used, in Unix seconds. Absent when it is unused.
    pub consumed_at: Option<i64>,
    /// The signature, in hex. Empty means unsigned.
    pub signature: String,
    /// The state at the time of the query.
    pub state: ApprovalState,
}

/// Issues one approval and returns its identifier.
///
/// `signature` is the hex HMAC-SHA256 over the grant facts. Pass the empty
/// string when the caller has no key to sign with. See the module comment.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `ttl_secs` is not positive, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn issue(
    pool: &SqlitePool,
    machine_id: &str,
    action_hash: &str,
    approver: &str,
    ttl_secs: i64,
    signature: &str,
) -> Result<String> {
    if ttl_secs <= 0 {
        return Err(AerieError::Invalid(
            "an approval needs a positive lifetime".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let issued_at = now_unix();
    let expires_at = issued_at.saturating_add(ttl_secs);
    sqlx::query(
        "INSERT INTO approvals (id, machine_id, action_hash, approver, issued_at, expires_at, \
         consumed_at, signature) VALUES (?, ?, ?, ?, ?, ?, NULL, ?)",
    )
    .bind(&id)
    .bind(machine_id)
    .bind(action_hash)
    .bind(approver)
    .bind(issued_at)
    .bind(expires_at)
    .bind(signature)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Consumes one approval.
///
/// Returns true only when this call changed an unused, unexpired grant. The
/// statement is one update, so two callers cannot both consume the same grant.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn consume(pool: &SqlitePool, id: &str) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE approvals SET consumed_at = ? \
         WHERE id = ? AND consumed_at IS NULL AND expires_at > ?",
    )
    .bind(now_unix())
    .bind(id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Returns the newest unused approval for one machine and one action.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn find_unconsumed(
    pool: &SqlitePool,
    machine_id: &str,
    action_hash: &str,
) -> Result<Option<String>> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM approvals \
         WHERE machine_id = ? AND action_hash = ? AND consumed_at IS NULL AND expires_at > ? \
         ORDER BY expires_at DESC, issued_at DESC LIMIT 1",
    )
    .bind(machine_id)
    .bind(action_hash)
    .bind(now_unix())
    .fetch_optional(pool)
    .await?;
    Ok(id)
}

/// Deletes every expired approval and returns how many rows it removed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn prune_expired(pool: &SqlitePool) -> Result<u64> {
    let result = sqlx::query("DELETE FROM approvals WHERE expires_at <= ?")
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// Lists approvals, newest first, and marks the state of each one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool, machine_id: Option<&str>) -> Result<Vec<ApprovalRow>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, action_hash, approver, issued_at, expires_at, consumed_at, \
         signature FROM approvals WHERE (? IS NULL OR machine_id = ?) \
         ORDER BY issued_at DESC, id DESC",
    )
    .bind(machine_id)
    .bind(machine_id)
    .fetch_all(pool)
    .await?;
    let now = now_unix();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let consumed_at: Option<i64> = row.try_get("consumed_at")?;
        let expires_at: i64 = row.try_get("expires_at")?;
        let state = if consumed_at.is_some() {
            ApprovalState::Consumed
        } else if expires_at <= now {
            ApprovalState::Expired
        } else {
            ApprovalState::Pending
        };
        out.push(ApprovalRow {
            id: row.try_get("id")?,
            machine_id: row.try_get("machine_id")?,
            action_hash: row.try_get("action_hash")?,
            approver: row.try_get("approver")?,
            issued_at: row.try_get("issued_at")?,
            expires_at,
            consumed_at,
            signature: row.try_get("signature")?,
            state,
        });
    }
    Ok(out)
}

/// Consumes one approval and inserts one job in the same transaction.
///
/// The two writes share one transaction, so a job is never queued without a
/// used grant and a grant is never used without a queued job. Returns false
/// when the grant was already used or has expired, in which case no job row is
/// written.
///
/// The job insert repeats the columns of [`crate::jobs::create_job`], because
/// that function takes a pool and cannot join this transaction.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the argv cannot be serialized, and
/// [`AerieError::Storage`] when a write fails.
pub async fn consume_and_queue(
    pool: &SqlitePool,
    approval_id: &str,
    job: &NewJob<'_>,
    job_id: &str,
) -> Result<bool> {
    let argv_json =
        serde_json::to_string(job.argv).map_err(|e| AerieError::Invalid(format!("argv: {e}")))?;
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let consumed = sqlx::query(
        "UPDATE approvals SET consumed_at = ? \
         WHERE id = ? AND consumed_at IS NULL AND expires_at > ?",
    )
    .bind(now)
    .bind(approval_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if consumed.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO jobs (id, machine_id, conversation_id, kind, argv_json, cwd, env_json, \
         risk_class, network_policy, status, requested_by, approval_id, created_at) \
         VALUES (?, ?, ?, 'exec', ?, ?, ?, ?, ?, 'queued', ?, ?, ?) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(job_id)
    .bind(job.machine_id)
    .bind(job.conversation_id)
    .bind(argv_json)
    .bind(job.cwd)
    .bind(job.env_json)
    .bind(job.risk_class)
    .bind(job.network_policy)
    .bind(job.requested_by)
    .bind(approval_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> SqlitePool {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        store.pool().clone()
    }

    fn job<'a>(machine_id: &'a str, argv: &'a [String]) -> NewJob<'a> {
        NewJob {
            machine_id,
            conversation_id: None,
            argv,
            cwd: ".",
            env_json: "{}",
            risk_class: "R2",
            network_policy: "none",
            requested_by: None,
        }
    }

    #[tokio::test]
    async fn a_grant_is_single_use() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        assert!(consume(&pool, &id).await.unwrap());
        assert!(!consume(&pool, &id).await.unwrap());
    }

    #[tokio::test]
    async fn an_expired_grant_cannot_be_consumed() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 1, "")
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(!consume(&pool, &id).await.unwrap());
        assert_eq!(prune_expired(&pool).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_grant_for_another_action_does_not_match() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        assert_eq!(find_unconsumed(&pool, "m-1", "def").await.unwrap(), None);
        assert_eq!(find_unconsumed(&pool, "m-2", "abc").await.unwrap(), None);
        assert_eq!(
            find_unconsumed(&pool, "m-1", "abc").await.unwrap(),
            Some(id)
        );
    }

    #[tokio::test]
    async fn queueing_consumes_the_grant_and_writes_one_job() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        let argv = vec!["touch".to_owned(), "x".to_owned()];
        assert!(
            consume_and_queue(&pool, &id, &job("m-1", &argv), "job-1")
                .await
                .unwrap()
        );
        assert_eq!(crate::test_support::job_count(&pool).await, 1);
        assert!(
            !consume_and_queue(&pool, &id, &job("m-1", &argv), "job-2")
                .await
                .unwrap()
        );
        assert_eq!(crate::test_support::job_count(&pool).await, 1);
    }

    #[tokio::test]
    async fn listing_reports_the_state() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let pending = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        let expired = issue(&pool, "m-1", "def", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = ?")
            .bind(&expired)
            .execute(&pool)
            .await
            .unwrap();
        let consumed = issue(&pool, "m-2", "ghi", &owner.user_id.to_string(), 300, "")
            .await
            .unwrap();
        assert!(consume(&pool, &consumed).await.unwrap());

        let rows = list(&pool, None).await.unwrap();
        assert_eq!(rows.len(), 3);
        let state = |id: &str| rows.iter().find(|row| row.id == id).unwrap().state;
        assert_eq!(state(&pending), ApprovalState::Pending);
        assert_eq!(state(&expired), ApprovalState::Expired);
        assert_eq!(state(&consumed), ApprovalState::Consumed);

        let scoped = list(&pool, Some("m-2")).await.unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].id, consumed);
    }

    #[tokio::test]
    async fn a_non_positive_ttl_is_refused() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        assert!(
            issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 0, "")
                .await
                .is_err()
        );
    }
}
