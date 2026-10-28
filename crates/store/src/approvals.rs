//! Per-action approvals.
//!
//! An approval is a grant for one exact action on one machine. The action hash
//! covers the argument vector, so a grant for one command never allows another
//! command. A grant is single use: [`consume`] marks it, and a second attempt
//! fails.
//!
//! # Signature
//!
//! The `signature` column holds a hex HMAC-SHA256 over
//! `(id, machine_id, action_hash, expires_at)` with a key derived from the
//! master key. [`issue`] signs every row and [`find_unconsumed`] verifies the
//! signature of every candidate, so a row that somebody edits by hand cannot be
//! spent. The hub installs the key with [`install_signing_key`] at startup.
//!
//! The key must be installed before either function is called. Without a key
//! an approval cannot be issued and no row verifies, so the check fails closed.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

use crate::jobs::NewJob;
use crate::kdf::{KEY_LEN, expand_sha256_32};
use crate::secret_store::MasterKey;

/// The key that signs and verifies approval rows in this process.
///
/// A process-wide value is enough because the hub derives it once from the
/// master key at startup and every approval path runs in that process. A lock
/// keeps the tests able to install their own key.
static SIGNING_KEY: std::sync::RwLock<Option<[u8; KEY_LEN]>> = std::sync::RwLock::new(None);

/// Derives the approval signing key from the master key.
///
/// The derivation is HKDF-SHA256 with a fixed info string, so every hub process
/// that holds the same master key derives the same approval key, and no other
/// use of the master key reveals this one. [`expand_sha256_32`] has no failure
/// path, so a key is never a fallback value.
#[must_use]
pub fn derive_signing_key(master: &MasterKey) -> [u8; KEY_LEN] {
    expand_sha256_32(
        b"aerie approval signature",
        b"approval-grant-hmac-v1",
        master.expose(),
    )
}

/// Installs the key that this process uses to sign and verify approvals.
///
/// The hub calls this once at startup, after it derives the key from the master
/// key. A later call replaces the key, which the tests use.
pub fn install_signing_key(key: [u8; KEY_LEN]) {
    match SIGNING_KEY.write() {
        Ok(mut slot) => *slot = Some(key),
        Err(poisoned) => *poisoned.into_inner() = Some(key),
    }
}

fn signing_key() -> Option<[u8; KEY_LEN]> {
    match SIGNING_KEY.read() {
        Ok(slot) => *slot,
        Err(poisoned) => *poisoned.into_inner(),
    }
}

/// Returns the parts that a signature covers, in order.
fn signed_parts(id: &str, machine_id: &str, action_hash: &str, expires_at: i64) -> [String; 4] {
    [
        id.to_owned(),
        machine_id.to_owned(),
        action_hash.to_owned(),
        expires_at.to_string(),
    ]
}

fn verify_row(
    id: &str,
    machine_id: &str,
    action_hash: &str,
    expires_at: i64,
    signature: &str,
) -> bool {
    let Some(key) = signing_key() else {
        return false;
    };
    let parts = signed_parts(id, machine_id, action_hash, expires_at);
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    aerie_policy::grant::verify(&key, &refs, signature)
}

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
    /// The signature, in hex. An empty value means the row is unsigned.
    pub signature: String,
    /// The state at the time of the query.
    pub state: ApprovalState,
}

/// Issues one signed approval and returns its identifier.
///
/// The signature covers `(id, machine_id, action_hash, expires_at)`.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `ttl_secs` is not positive,
/// [`AerieError::Config`] when no signing key is installed, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn issue(
    pool: &SqlitePool,
    machine_id: &str,
    action_hash: &str,
    approver: &str,
    ttl_secs: i64,
) -> Result<String> {
    if ttl_secs <= 0 {
        return Err(AerieError::Invalid(
            "an approval needs a positive lifetime".to_owned(),
        ));
    }
    let Some(key) = signing_key() else {
        return Err(AerieError::Config(
            "the approval signing key is not installed".to_owned(),
        ));
    };
    let id = uuid::Uuid::new_v4().to_string();
    let issued_at = now_unix();
    let expires_at = issued_at.saturating_add(ttl_secs);
    let parts = signed_parts(&id, machine_id, action_hash, expires_at);
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let signature = aerie_policy::grant::sign(&key, &refs);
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
    .bind(&signature)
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
/// Every candidate must carry a signature that this hub verifies. A row that
/// somebody edited by hand fails the check and is never returned.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when a row exists but no row verifies,
/// and [`AerieError::Storage`] when the query fails.
pub async fn find_unconsumed(
    pool: &SqlitePool,
    machine_id: &str,
    action_hash: &str,
) -> Result<Option<String>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, action_hash, expires_at, signature FROM approvals \
         WHERE machine_id = ? AND action_hash = ? AND consumed_at IS NULL AND expires_at > ? \
         ORDER BY expires_at DESC, issued_at DESC",
    )
    .bind(machine_id)
    .bind(action_hash)
    .bind(now_unix())
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    for row in rows {
        let id: String = row.try_get("id")?;
        let stored_machine: String = row.try_get("machine_id")?;
        let stored_hash: String = row.try_get("action_hash")?;
        let expires_at: i64 = row.try_get("expires_at")?;
        let signature: String = row.try_get("signature")?;
        if verify_row(&id, &stored_machine, &stored_hash, expires_at, &signature) {
            return Ok(Some(id));
        }
    }
    Err(AerieError::PolicyDenied(
        "the approval is not signed by this hub".to_owned(),
    ))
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

/// Builds one approval row from a query result.
fn row_from_sql(row: &sqlx::sqlite::SqliteRow, now: i64) -> Result<ApprovalRow> {
    let consumed_at: Option<i64> = row.try_get("consumed_at")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let state = if consumed_at.is_some() {
        ApprovalState::Consumed
    } else if expires_at <= now {
        ApprovalState::Expired
    } else {
        ApprovalState::Pending
    };
    Ok(ApprovalRow {
        id: row.try_get("id")?,
        machine_id: row.try_get("machine_id")?,
        action_hash: row.try_get("action_hash")?,
        approver: row.try_get("approver")?,
        issued_at: row.try_get("issued_at")?,
        expires_at,
        consumed_at,
        signature: row.try_get("signature")?,
        state,
    })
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
        out.push(row_from_sql(&row, now)?);
    }
    Ok(out)
}

/// Returns one approval row by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &SqlitePool, id: &str) -> Result<Option<ApprovalRow>> {
    let row = sqlx::query(
        "SELECT id, machine_id, action_hash, approver, issued_at, expires_at, consumed_at, \
         signature FROM approvals WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref()
        .map(|row| row_from_sql(row, now_unix()))
        .transpose()
}

/// Returns true when the stored signature covers this row.
///
/// A caller that is about to send the row facts to an agent checks this first.
/// A row that somebody edited by hand fails the check.
#[must_use]
pub fn row_is_signed(row: &ApprovalRow) -> bool {
    verify_row(
        &row.id,
        &row.machine_id,
        &row.action_hash,
        row.expires_at,
        &row.signature,
    )
}

/// Signs one grant with the approval key that this process installed.
///
/// The parts are `(id, machine_id, action_hash, expires_at)`, the same parts
/// that the agent checks. The caller builds the protocol grant from the
/// returned signature. This function never returns the key.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when no signing key is installed.
pub fn sign_grant(
    id: &str,
    machine_id: &str,
    action_hash: &str,
    expires_at: i64,
) -> Result<String> {
    let Some(key) = signing_key() else {
        return Err(AerieError::Config(
            "the approval signing key is not installed".to_owned(),
        ));
    };
    let parts = signed_parts(id, machine_id, action_hash, expires_at);
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    Ok(aerie_policy::grant::sign(&key, &refs))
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
         risk_class, network_policy, status, requested_by, approval_id, created_at, container, \
         container_image) VALUES (?, ?, ?, 'exec', ?, ?, ?, ?, ?, 'queued', ?, ?, ?, ?, ?) \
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
    // The container request is part of the job. A path that writes the row
    // without it runs the job less isolated than the caller asked for, and
    // nothing downstream can tell the difference.
    .bind(i64::from(job.container.is_some()))
    .bind(job.container.unwrap_or(""))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    const TEST_KEY: [u8; KEY_LEN] = [7u8; KEY_LEN];

    async fn pool() -> SqlitePool {
        install_signing_key(TEST_KEY);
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
            container: None,
        }
    }

    #[tokio::test]
    async fn a_grant_is_single_use() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        assert!(consume(&pool, &id).await.unwrap());
        assert!(!consume(&pool, &id).await.unwrap());
    }

    #[tokio::test]
    async fn an_expired_grant_cannot_be_consumed() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 1)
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
    async fn an_approved_job_keeps_the_container_it_asked_for() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        let argv = vec!["/bin/touch".to_owned(), "/tmp/x".to_owned()];
        let mut queued = job("m-1", &argv);
        queued.container = Some("alpine:3.20");
        let job_id = "job-1";
        assert!(
            consume_and_queue(&pool, &id, &queued, job_id)
                .await
                .unwrap()
        );

        let next = crate::jobs::next_queued(&pool, "m-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            next.container.as_deref(),
            Some("alpine:3.20"),
            "an approval must not drop the container the caller asked for"
        );
    }

    #[tokio::test]
    async fn a_grant_for_another_action_does_not_match() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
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
    async fn an_edited_row_is_refused() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        assert_eq!(
            find_unconsumed(&pool, "m-1", "abc").await.unwrap(),
            Some(id.clone())
        );
        sqlx::query("UPDATE approvals SET expires_at = expires_at + 1000 WHERE id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        let error = find_unconsumed(&pool, "m-1", "abc").await.unwrap_err();
        assert_eq!(error.message(), "the approval is not signed by this hub");
    }

    #[tokio::test]
    async fn a_row_with_a_changed_action_hash_is_refused() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET action_hash = 'def' WHERE id = ?")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        let error = find_unconsumed(&pool, "m-1", "def").await.unwrap_err();
        assert_eq!(error.message(), "the approval is not signed by this hub");
    }

    #[tokio::test]
    async fn queueing_consumes_the_grant_and_writes_one_job() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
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
        let pending = issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        let expired = issue(&pool, "m-1", "def", &owner.user_id.to_string(), 300)
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = ?")
            .bind(&expired)
            .execute(&pool)
            .await
            .unwrap();
        let consumed = issue(&pool, "m-2", "ghi", &owner.user_id.to_string(), 300)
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
            issue(&pool, "m-1", "abc", &owner.user_id.to_string(), 0)
                .await
                .is_err()
        );
    }
}
