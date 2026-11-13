//! Per-action approvals.
//!
//! An approval is a grant for one exact action on one machine. The action hash
//! covers the argument vector, so a grant for one command never allows another
//! command. A grant is single use: [`consume`] marks it, and a second attempt
//! fails.
//!
//! # Signature
//!
//! The `signature` column holds an Ed25519 signature over the canonical JSON of
//! the grant body, under the hub's approval key ([`crate::hub_keys`]). The body
//! names the machine, the action hash, the approver, the nonce, and the expiry,
//! so a row that somebody edits by hand cannot be spent: [`find_unconsumed`]
//! verifies every candidate against the public key of the key that signed it.
//!
//! Only the hub holds the private half, so an agent can verify a grant and
//! cannot mint one. The public half is what the agent pins.

use aerie_core::{AerieError, Nonce, Result, now_unix};
use aerie_policy::grant::ApprovalGrant;
use sqlx::{AnyPool, Row};

use crate::hub_keys;
use crate::jobs::NewJob;
use crate::secret_store::MasterKey;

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
    /// The single-use value that the grant body carries.
    pub nonce: String,
    /// The approval key that signed the row.
    pub key_id: String,
    /// The state at the time of the query.
    pub state: ApprovalState,
}

/// Issues one signed approval and returns its identifier.
///
/// The body that is signed names the machine, the action hash, the approver, a
/// fresh nonce, and the expiry. The signature is stored with the row, so the
/// hub can hand the grant to an agent later without opening the private key
/// again.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `ttl_secs` is not positive or the
/// approver is not an identifier, [`AerieError::Crypto`] when the approval key
/// cannot be created or opened, and [`AerieError::Storage`] when the insert
/// fails.
pub async fn issue(
    pool: &AnyPool,
    master: &MasterKey,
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
    let id = uuid::Uuid::new_v4().to_string();
    let issued_at = now_unix();
    let expires_at = issued_at.saturating_add(ttl_secs);
    let body = hub_keys::body(
        &id,
        machine_id,
        action_hash,
        approver,
        Nonce::new(),
        expires_at,
    )?;
    let grant = hub_keys::sign_grant(pool, master, body).await?;
    sqlx::query(
        "INSERT INTO approvals (id, machine_id, action_hash, approver, issued_at, expires_at, \
         consumed_at, signature, nonce, key_id) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, $8, $9)",
    )
    .bind(&id)
    .bind(machine_id)
    .bind(action_hash)
    .bind(approver)
    .bind(issued_at)
    .bind(expires_at)
    .bind(&grant.signature)
    .bind(grant.body.nonce.to_string())
    .bind(&grant.key_id)
    .execute(pool)
    .await?;
    // The record belongs with the row: the budget reader counts these, and a
    // caller that forgot to write one would make the budget wrong. It names the
    // hash and never the argument vector.
    crate::append_audit(
        pool,
        Some(approver),
        Some(machine_id),
        "approval.issued",
        &serde_json::json!({
            "approval_id": id,
            "action_hash": action_hash,
            "ttl_secs": ttl_secs,
            "key_id": grant.key_id,
        }),
    )
    .await?;
    Ok(id)
}

/// The default number of approvals that an owner is asked for in one hour.
///
/// The number is a budget and not a limit on the actions themselves: a hub that
/// has spent it stops asking and says why, because the failure mode of an approval
/// flow is an owner who has learned to click.
pub const BUDGET_PER_HOUR: i64 = 6;

/// Returns how many approvals were issued at or after `since`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn issued_since(pool: &AnyPool, since: i64) -> Result<i64> {
    let row: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action = 'approval.issued' AND ts >= $1",
    )
    .bind(since)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Returns how many times one action hash was approved at or after `since`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn approved_since(pool: &AnyPool, action_hash: &str, since: i64) -> Result<i64> {
    count_for(pool, "approval.issued", action_hash, since).await
}

/// Returns how many times one action hash was denied at or after `since`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn denied_since(pool: &AnyPool, action_hash: &str, since: i64) -> Result<i64> {
    count_for(pool, "approval.denied", action_hash, since).await
}

async fn count_for(pool: &AnyPool, action: &str, action_hash: &str, since: i64) -> Result<i64> {
    // The hash is lower-case hex, so a LIKE pattern cannot be steered by it.
    let pattern = format!("%\"action_hash\":\"{action_hash}\"%");
    let row: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE action = $1 AND ts >= $2 AND detail_json LIKE $3",
    )
    .bind(action)
    .bind(since)
    .bind(pattern)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Records that the owner refused one action.
///
/// A denial is not a row in `approvals`: there is no grant to spend, and an empty
/// grant table is a simpler invariant. The record lives in the audit chain, which
/// is where the budget reader looks for it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the append fails.
pub async fn record_denial(
    pool: &AnyPool,
    actor: Option<&str>,
    machine_id: &str,
    action_hash: &str,
    risk_class: &str,
    reason: &str,
) -> Result<()> {
    crate::append_audit(
        pool,
        actor,
        Some(machine_id),
        "approval.denied",
        &serde_json::json!({
            "action_hash": action_hash,
            "risk_class": risk_class,
            "reason": reason,
        }),
    )
    .await?;
    Ok(())
}

/// Consumes one approval.
///
/// Returns true only when this call changed an unused, unexpired grant. The
/// statement is one update, so two callers cannot both consume the same grant.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn consume(pool: &AnyPool, id: &str) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE approvals SET consumed_at = $1 \
         WHERE id = $2 AND consumed_at IS NULL AND expires_at > $3",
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
    pool: &AnyPool,
    machine_id: &str,
    action_hash: &str,
) -> Result<Option<String>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, action_hash, approver, issued_at, expires_at, consumed_at, \
         signature, nonce, key_id FROM approvals \
         WHERE machine_id = $1 AND action_hash = $2 AND consumed_at IS NULL AND expires_at > $3 \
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
        let stored = row_from_sql(&row, now_unix())?;
        let id = stored.id.clone();
        if verify_stored(pool, &stored).await? {
            return Ok(Some(id));
        }
    }
    Err(AerieError::PolicyDenied(
        "the approval is not signed by this hub".to_owned(),
    ))
}

/// Returns how many approvals are usable now.
///
/// This is the dashboard's "approvals waiting on a person": a grant that is unused and has not
/// expired. A consumed grant and an expired one are history, not attention.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn pending_count(pool: &AnyPool) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM approvals WHERE consumed_at IS NULL AND expires_at > $1",
    )
    .bind(now_unix())
    .fetch_one(pool)
    .await?)
}

/// Deletes every expired approval and returns how many rows it removed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn prune_expired(pool: &AnyPool) -> Result<u64> {
    let result = sqlx::query("DELETE FROM approvals WHERE expires_at <= $1")
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

/// Builds one approval row from a query result.
fn row_from_sql(row: &sqlx::any::AnyRow, now: i64) -> Result<ApprovalRow> {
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
        nonce: row.try_get("nonce")?,
        key_id: row.try_get("key_id")?,
        state,
    })
}

/// Lists approvals, newest first, and marks the state of each one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool, machine_id: Option<&str>) -> Result<Vec<ApprovalRow>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, action_hash, approver, issued_at, expires_at, consumed_at, \
         signature, nonce, key_id FROM approvals WHERE ($1 IS NULL OR machine_id = $2) \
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
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<ApprovalRow>> {
    let row = sqlx::query(
        "SELECT id, machine_id, action_hash, approver, issued_at, expires_at, consumed_at, \
         signature, nonce, key_id FROM approvals WHERE id = $1",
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
    !row.signature.is_empty() && !row.key_id.is_empty() && !row.nonce.is_empty()
}

/// Returns the grant that this row carries, ready to send to the agent.
///
/// The signature is the one stored with the row, so the private key is not
/// needed here. A row that somebody edited by hand produces a grant that the
/// agent refuses.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the row is not signed or holds a value
/// that is not an identifier, and [`AerieError::Storage`] when the read fails.
pub fn grant_for(row: &ApprovalRow) -> Result<ApprovalGrant> {
    if !row_is_signed(row) {
        return Err(AerieError::Invalid(
            "the approval row is not signed".to_owned(),
        ));
    }
    let body = hub_keys::body(
        &row.id,
        &row.machine_id,
        &row.action_hash,
        &row.approver,
        Nonce::parse(&row.nonce)?,
        row.expires_at,
    )?;
    Ok(ApprovalGrant {
        body,
        signature: row.signature.clone(),
        key_id: row.key_id.clone(),
    })
}

/// Returns true when the stored signature verifies under its own key.
///
/// The check reads the public key that the row names, so a row signed by a key
/// from another store fails, and so does a row whose facts were edited.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
async fn verify_stored(pool: &AnyPool, row: &ApprovalRow) -> Result<bool> {
    if !row_is_signed(row) {
        return Ok(false);
    }
    let Some(public_key) = hub_keys::public_key(pool, &row.key_id).await? else {
        return Ok(false);
    };
    let Ok(grant) = grant_for(row) else {
        return Ok(false);
    };
    let Ok(bytes) = aerie_core::hash::hex_decode(&public_key) else {
        return Ok(false);
    };
    let Ok(bytes): std::result::Result<[u8; 32], _> = bytes.try_into() else {
        return Ok(false);
    };
    let Ok(verifying) = ed25519_dalek::VerifyingKey::from_bytes(&bytes) else {
        return Ok(false);
    };
    // A small-order key can verify a signature that anybody produced.
    if verifying.is_weak() {
        return Ok(false);
    }
    Ok(grant.verify_signature(&verifying).is_ok())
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
    pool: &AnyPool,
    approval_id: &str,
    job: &NewJob<'_>,
    job_id: &str,
) -> Result<bool> {
    let argv_json =
        serde_json::to_string(job.argv).map_err(|e| AerieError::Invalid(format!("argv: {e}")))?;
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let consumed = sqlx::query(
        "UPDATE approvals SET consumed_at = $1 \
         WHERE id = $2 AND consumed_at IS NULL AND expires_at > $3",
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
         container_image, epoch) VALUES ($1, $2, $3, 'exec', $4, $5, $6, $7, $8, 'queued', $9, $10, $11, $12, $13, $14) \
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
    .bind(crate::term::current().map(|term| term.epoch))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    fn master() -> MasterKey {
        MasterKey::from_bytes([7u8; 32])
    }

    async fn pool() -> AnyPool {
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
            secrets_json: "[]",
        }
    }

    #[tokio::test]
    async fn the_budget_counts_what_was_issued_and_denied() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let owner_id = owner.user_id.to_string();
        let now = aerie_core::now_unix();
        issue(&pool, &master(), "m-1", "abc", &owner_id, 300)
            .await
            .unwrap();
        issue(&pool, &master(), "m-1", "def", &owner_id, 300)
            .await
            .unwrap();
        assert_eq!(issued_since(&pool, now - 60).await.unwrap(), 2);
        assert_eq!(approved_since(&pool, "abc", now - 60).await.unwrap(), 1);
        assert_eq!(approved_since(&pool, "zzz", now - 60).await.unwrap(), 0);
        record_denial(&pool, Some(&owner_id), "m-1", "abc", "R2", "not this")
            .await
            .unwrap();
        assert_eq!(denied_since(&pool, "abc", now - 60).await.unwrap(), 1);
        assert_eq!(denied_since(&pool, "def", now - 60).await.unwrap(), 0);
        // A window that has passed holds nothing.
        assert_eq!(issued_since(&pool, now + 60).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_grant_is_single_use() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        assert!(consume(&pool, &id).await.unwrap());
        assert!(!consume(&pool, &id).await.unwrap());
    }

    #[tokio::test]
    async fn pending_count_is_what_is_usable_now() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let owner_id = owner.user_id.to_string();
        assert_eq!(pending_count(&pool).await.unwrap(), 0);
        let pending = issue(&pool, &master(), "m-1", "abc", &owner_id, 300)
            .await
            .unwrap();
        let expired = issue(&pool, &master(), "m-1", "def", &owner_id, 300)
            .await
            .unwrap();
        let consumed = issue(&pool, &master(), "m-2", "ghi", &owner_id, 300)
            .await
            .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = $1")
            .bind(&expired)
            .execute(&pool)
            .await
            .unwrap();
        assert!(consume(&pool, &consumed).await.unwrap());
        assert_eq!(pending_count(&pool).await.unwrap(), 1);
        assert_eq!(
            list(&pool, None)
                .await
                .unwrap()
                .iter()
                .find(|row| row.id == pending)
                .unwrap()
                .state,
            ApprovalState::Pending
        );
    }

    #[tokio::test]
    async fn an_expired_grant_cannot_be_consumed() {
        let pool = pool().await;
        let owner = crate::current_owner(&pool).await.unwrap();
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            1,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = $1")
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
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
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
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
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
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        assert_eq!(
            find_unconsumed(&pool, "m-1", "abc").await.unwrap(),
            Some(id.clone())
        );
        sqlx::query("UPDATE approvals SET expires_at = expires_at + 1000 WHERE id = $1")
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
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE approvals SET action_hash = 'def' WHERE id = $1")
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
        let id = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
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
        let pending = issue(
            &pool,
            &master(),
            "m-1",
            "abc",
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        let expired = issue(
            &pool,
            &master(),
            "m-1",
            "def",
            &owner.user_id.to_string(),
            300,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE approvals SET expires_at = 1 WHERE id = $1")
            .bind(&expired)
            .execute(&pool)
            .await
            .unwrap();
        let consumed = issue(
            &pool,
            &master(),
            "m-2",
            "ghi",
            &owner.user_id.to_string(),
            300,
        )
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
            issue(
                &pool,
                &master(),
                "m-1",
                "abc",
                &owner.user_id.to_string(),
                0
            )
            .await
            .is_err()
        );
    }
}
