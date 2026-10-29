//! Machine enrolment and machine authentication.
//!
//! Two different secrets live here and they get two different hash functions.
//!
//! An enrolment token and a machine secret are both 32 random bytes, so a
//! single SHA-256 is enough: there is nothing to guess. Argon2id is for a
//! password, where an attacker can try a dictionary. Using Argon2 for 256 bits
//! of entropy would only slow down the hub on every connect.
//!
//! The rule for both: the plaintext leaves the hub exactly once, and a new
//! plaintext can only come from a rotation.

use aerie_core::hash::{hex_encode, sha256};
use aerie_core::{AerieError, MachineId, Result, UserId, now_unix};
use rand::RngCore;
use sqlx::{Row, SqlitePool};

/// The number of random bytes in a token or a secret.
pub const SECRET_BYTES: usize = 32;

/// The shortest accepted token, in characters, after decoding.
const TOKEN_HEX_LEN: usize = SECRET_BYTES * 2;

/// How long after an enrolment a retry may reclaim the machine row.
///
/// A retry inside this window means the agent never read the receipt, which is
/// the case this exists for. A retry later than this means something else went
/// wrong, and a fresh token is the honest answer.
pub const RECLAIM_WINDOW_SECS: i64 = 300;

/// A token that the hub issues once and an agent spends once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssuedToken {
    /// The row identifier.
    pub id: String,
    /// The plaintext token. The hub shows it once and keeps no copy.
    pub token: String,
    /// A short prefix for the UI, so a user can tell two tokens apart.
    pub hint: String,
    /// When the token stops working, in Unix seconds.
    pub expires_at: i64,
}

/// The result of a successful enrolment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Enrolled {
    /// True when the row existed and the secret was rotated for a retry.
    pub reclaimed: bool,
    /// The machine identifier that the hub assigned.
    pub machine_id: MachineId,
    /// The plaintext machine secret. The agent writes it to a `0600` file.
    pub secret: String,
}

/// The machine facts that enrolment records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrolRequest {
    /// The host name as the agent reports it.
    pub hostname: String,
    /// The operating system family.
    pub os: String,
    /// The CPU architecture.
    pub arch: String,
    /// The agent build version.
    pub agent_version: String,
    /// The binary integrity hash, when the agent computed one.
    pub integrity_hash: Option<String>,
}

/// Returns a fresh random value as lowercase hex.
#[must_use]
pub fn random_secret() -> String {
    let mut bytes = [0u8; SECRET_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex_encode(&bytes)
}

/// Returns the stored hash of a token or a secret.
#[must_use]
pub fn hash_secret(value: &str) -> String {
    hex_encode(&sha256(value.as_bytes()))
}

/// Checks the shape of a token before any database work.
///
/// A malformed token is refused with the same error as an unknown one, so a
/// caller cannot tell the two apart from the outside.
fn check_token_shape(token: &str) -> Result<()> {
    if token.len() != TOKEN_HEX_LEN || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AerieError::Invalid(
            "the enrolment token is not valid".to_owned(),
        ));
    }
    Ok(())
}

/// Issues one enrolment token.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the lifetime is not positive, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn issue_token(
    pool: &SqlitePool,
    created_by: &UserId,
    lifetime_secs: i64,
) -> Result<IssuedToken> {
    if lifetime_secs <= 0 {
        return Err(AerieError::Invalid(
            "the token lifetime must be positive".to_owned(),
        ));
    }
    let token = random_secret();
    let id = uuid::Uuid::new_v4().to_string();
    let hint = token.chars().take(8).collect::<String>();
    let now = now_unix();
    let expires_at = now.saturating_add(lifetime_secs);
    sqlx::query(
        "INSERT INTO enrollment_tokens (id, token_hash, hint, uses_left, expires_at, created_by, \
         created_at) VALUES ($1, $2, $3, 1, $4, $5, $6)",
    )
    .bind(&id)
    .bind(hash_secret(&token))
    .bind(&hint)
    .bind(expires_at)
    .bind(created_by.to_string())
    .bind(now)
    .execute(pool)
    .await?;
    Ok(IssuedToken {
        id,
        token,
        hint,
        expires_at,
    })
}

/// Spends one enrolment token inside a transaction.
///
/// The update is conditional, so two agents that race with the same token
/// cannot both succeed.
async fn spend_token(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, token: &str) -> Result<()> {
    check_token_shape(token)?;
    let now = now_unix();
    let result = sqlx::query(
        "UPDATE enrollment_tokens SET uses_left = uses_left - 1, used_at = $1 \
         WHERE token_hash = $2 AND uses_left > 0 AND expires_at > $3",
    )
    .bind(now)
    .bind(hash_secret(token))
    .bind(now)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::Invalid(
            "the enrolment token is expired, spent, or unknown".to_owned(),
        ));
    }
    Ok(())
}

/// Enrols a machine with a one-time token.
///
/// The token and the machine row are written in one transaction, so a failed
/// insert does not spend the token.
///
/// A machine that was enrolled but never connected can be reclaimed by a retry
/// that presents the same attempt identifier within [`RECLAIM_WINDOW_SECS`]. The reclaim rotates the
/// secret and returns the same machine row, so a client that failed before it
/// read the receipt does not leave an orphan and does not need a fresh token.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad token, and
/// [`AerieError::Storage`] when a write fails.
pub async fn enrol_machine(
    pool: &SqlitePool,
    token: &str,
    attempt: &str,
    request: &EnrolRequest,
) -> Result<Enrolled> {
    if attempt.trim().is_empty() {
        return Err(AerieError::Invalid(
            "an enrolment attempt identifier is required".to_owned(),
        ));
    }
    let machine_id = MachineId::new();
    let secret = random_secret();
    let mut tx = pool.begin().await?;
    if spend_token(&mut tx, token).await.is_err() {
        tx.rollback().await?;
        return reclaim(pool, token, attempt).await;
    }
    sqlx::query(
        "INSERT INTO machines (id, name, hostname, os, arch, agent_version, integrity_hash, status, \
         enrolment_attempt, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8, $9)",
    )
    .bind(machine_id.to_string())
    .bind(&request.hostname)
    .bind(&request.hostname)
    .bind(&request.os)
    .bind(&request.arch)
    .bind(&request.agent_version)
    .bind(request.integrity_hash.as_deref())
    .bind(attempt)
    .bind(now_unix())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO machine_secrets (machine_id, secret_hash, created_at) VALUES ($1, $2, $3)",
    )
    .bind(machine_id.to_string())
    .bind(hash_secret(&secret))
    .bind(now_unix())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE enrollment_tokens SET machine_id = $1 WHERE token_hash = $2")
        .bind(machine_id.to_string())
        .bind(hash_secret(token))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Enrolled {
        reclaimed: false,
        machine_id,
        secret,
    })
}

/// Takes over a machine row that an earlier attempt created and never used.
async fn reclaim(pool: &SqlitePool, token: &str, attempt: &str) -> Result<Enrolled> {
    let now = now_unix();
    let row = sqlx::query(
        "SELECT t.machine_id, t.used_at, m.status, m.last_seen, m.enrolment_attempt \
         FROM enrollment_tokens t JOIN machines m ON m.id = t.machine_id \
         WHERE t.token_hash = $1",
    )
    .bind(hash_secret(token))
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Err(AerieError::Invalid(
            "the enrolment token is expired, spent, or unknown".to_owned(),
        ));
    };
    let machine_id: String = row.try_get("machine_id")?;
    let used_at: Option<i64> = row.try_get("used_at")?;
    let status: String = row.try_get("status")?;
    let last_seen: Option<i64> = row.try_get("last_seen")?;
    let stored_attempt: Option<String> = row.try_get("enrolment_attempt")?;

    let recent = used_at.is_some_and(|used| now.saturating_sub(used) <= RECLAIM_WINDOW_SECS);
    let same_agent = stored_attempt.as_deref() == Some(attempt);
    let unused = status == "pending" && last_seen.is_none();
    if !(recent && same_agent && unused) {
        return Err(AerieError::Invalid(
            "the enrolment token is expired, spent, or unknown".to_owned(),
        ));
    }

    let machine_id = MachineId::parse(&machine_id)?;
    let secret = rotate_secret(pool, &machine_id).await?;
    Ok(Enrolled {
        reclaimed: true,
        machine_id,
        secret,
    })
}

/// Checks a machine secret.
///
/// A revoked, quarantined, or unknown machine returns `false`, and so does a
/// wrong secret. The caller cannot tell the cases apart on purpose.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn verify_machine_secret(
    pool: &SqlitePool,
    machine_id: &MachineId,
    secret: &str,
) -> Result<bool> {
    let row = sqlx::query(
        "SELECT s.secret_hash FROM machine_secrets s JOIN machines m ON m.id = s.machine_id \
         WHERE s.machine_id = $1 AND m.status IN ('pending', 'active')",
    )
    .bind(machine_id.to_string())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let stored: String = row.try_get("secret_hash")?;
    Ok(constant_time_eq(
        stored.as_bytes(),
        hash_secret(secret).as_bytes(),
    ))
}

/// Rotates the machine secret and returns the new plaintext.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown machine, and
/// [`AerieError::Storage`] when the write fails.
pub async fn rotate_secret(pool: &SqlitePool, machine_id: &MachineId) -> Result<String> {
    let secret = random_secret();
    let result = sqlx::query(
        "UPDATE machine_secrets SET secret_hash = $1, rotated_at = $2 WHERE machine_id = $3",
    )
    .bind(hash_secret(&secret))
    .bind(now_unix())
    .bind(machine_id.to_string())
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("machine {machine_id}")));
    }
    Ok(secret)
}

/// Revokes a machine and removes its secret in one transaction.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown machine.
pub async fn revoke_machine(pool: &SqlitePool, machine_id: &MachineId) -> Result<()> {
    let mut tx = pool.begin().await?;
    let result =
        sqlx::query("UPDATE machines SET status = 'revoked', revoked_at = $1 WHERE id = $2")
            .bind(now_unix())
            .bind(machine_id.to_string())
            .execute(&mut *tx)
            .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("machine {machine_id}")));
    }
    sqlx::query("DELETE FROM machine_secrets WHERE machine_id = $1")
        .bind(machine_id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Revokes machines that enrolled and never connected.
///
/// A machine that a retry reclaimed is not in this set, because the retry keeps
/// the row. What is left is an agent that never came back, which is either a
/// mistake or an attempt. Either way the row should not sit in the fleet view.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn prune_pending(pool: &SqlitePool, older_than_secs: i64) -> Result<u64> {
    if older_than_secs < 0 {
        return Err(AerieError::Invalid(
            "the age must not be negative".to_owned(),
        ));
    }
    let cutoff = now_unix().saturating_sub(older_than_secs);
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        "SELECT id FROM machines WHERE status = 'pending' AND last_seen IS NULL AND created_at <= $1",
    )
    .bind(cutoff)
    .fetch_all(&mut *tx)
    .await?;
    let mut pruned = 0u64;
    for row in rows {
        let id: String = row.try_get("id")?;
        sqlx::query("DELETE FROM machine_secrets WHERE machine_id = $1")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE machines SET status = 'revoked', revoked_at = $1 WHERE id = $2")
            .bind(now_unix())
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        pruned += 1;
    }
    tx.commit().await?;
    Ok(pruned)
}

/// Compares two byte slices without an early exit on the first difference.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_owner() -> (crate::Store, UserId) {
        let store = crate::Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        (store, owner.user_id)
    }

    fn request() -> EnrolRequest {
        EnrolRequest {
            hostname: "host-a".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            agent_version: "0.0.0".to_owned(),
            integrity_hash: None,
        }
    }

    #[tokio::test]
    async fn a_token_enrols_one_machine() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let enrolled = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        assert!(
            verify_machine_secret(store.pool(), &enrolled.machine_id, &enrolled.secret)
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_token_creates_one_machine_row() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let first = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        let second = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        assert_eq!(second.machine_id, first.machine_id);
        let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(machines, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_token_is_refused() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        sqlx::query("UPDATE enrollment_tokens SET expires_at = 0 WHERE id = $1")
            .bind(&issued.id)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(
            enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_malformed_token_is_refused_before_the_query() {
        let (store, _owner) = store_with_owner().await;
        assert!(check_token_shape("short").is_err());
        let long = "z".repeat(TOKEN_HEX_LEN);
        assert!(check_token_shape(&long).is_err());
        assert!(check_token_shape(&"a".repeat(TOKEN_HEX_LEN)).is_ok());
        store.close().await;
    }

    #[tokio::test]
    async fn a_wrong_secret_is_refused() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let enrolled = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        let wrong = random_secret();
        assert!(
            !verify_machine_secret(store.pool(), &enrolled.machine_id, &wrong)
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_machine_is_refused() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let enrolled = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        revoke_machine(store.pool(), &enrolled.machine_id)
            .await
            .unwrap();
        assert!(
            !verify_machine_secret(store.pool(), &enrolled.machine_id, &enrolled.secret)
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_rotation_replaces_the_secret() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let enrolled = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        let new_secret = rotate_secret(store.pool(), &enrolled.machine_id)
            .await
            .unwrap();
        assert!(
            !verify_machine_secret(store.pool(), &enrolled.machine_id, &enrolled.secret)
                .await
                .unwrap()
        );
        assert!(
            verify_machine_secret(store.pool(), &enrolled.machine_id, &new_secret)
                .await
                .unwrap()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_retry_reclaims_the_row_and_rotates_the_secret() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let first = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        assert!(!first.reclaimed);

        let retry = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        assert!(retry.reclaimed);
        assert_eq!(retry.machine_id, first.machine_id);
        assert_ne!(retry.secret, first.secret);
        assert!(
            !verify_machine_secret(store.pool(), &first.machine_id, &first.secret)
                .await
                .unwrap()
        );
        assert!(
            verify_machine_secret(store.pool(), &retry.machine_id, &retry.secret)
                .await
                .unwrap()
        );
        let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(machines, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn an_attempt_survives_a_host_rename() {
        // The attempt names the installation, not the host name, so a renamed
        // machine still reclaims its own row. The token and the attempt are both
        // required, and the reclaim rotates the secret.
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let first = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        let mut renamed = request();
        renamed.hostname = "host-b".to_owned();
        let retry = enrol_machine(store.pool(), &issued.token, "attempt-a", &renamed)
            .await
            .unwrap();
        assert!(retry.reclaimed);
        assert_eq!(retry.machine_id, first.machine_id);
        store.close().await;
    }

    #[tokio::test]
    async fn a_machine_that_connected_cannot_be_reclaimed() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let first = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        crate::jobs::touch_machine(store.pool(), &first.machine_id)
            .await
            .unwrap();
        assert!(
            enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_retry_after_the_window_is_refused() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        sqlx::query("UPDATE enrollment_tokens SET used_at = $1 WHERE id = $2")
            .bind(now_unix() - RECLAIM_WINDOW_SECS - 1)
            .bind(&issued.id)
            .execute(store.pool())
            .await
            .unwrap();
        assert!(
            enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_new_machine_is_pending_until_it_connects() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        let enrolled = enrol_machine(store.pool(), &issued.token, "attempt-a", &request())
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(enrolled.machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "pending");
        assert!(
            verify_machine_secret(store.pool(), &enrolled.machine_id, &enrolled.secret)
                .await
                .unwrap()
        );
        crate::jobs::touch_machine(store.pool(), &enrolled.machine_id)
            .await
            .unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(enrolled.machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "active");
        store.close().await;
    }

    #[tokio::test]
    async fn pruning_revokes_only_a_machine_that_never_connected() {
        let (store, owner) = store_with_owner().await;
        let first = issue_token(store.pool(), &owner, 600).await.unwrap();
        let abandoned = enrol_machine(store.pool(), &first.token, "attempt-a", &request())
            .await
            .unwrap();
        let second = issue_token(store.pool(), &owner, 600).await.unwrap();
        let live = enrol_machine(store.pool(), &second.token, "attempt-a", &request())
            .await
            .unwrap();
        crate::jobs::touch_machine(store.pool(), &live.machine_id)
            .await
            .unwrap();

        let pruned = prune_pending(store.pool(), 0).await.unwrap();
        assert_eq!(pruned, 1);
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(abandoned.machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "revoked");
        let status: String = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
            .bind(live.machine_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(status, "active");
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_attempt_is_refused() {
        let (store, owner) = store_with_owner().await;
        let issued = issue_token(store.pool(), &owner, 600).await.unwrap();
        assert!(
            enrol_machine(store.pool(), &issued.token, " ", &request())
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_token_lifetime_must_be_positive() {
        let (store, owner) = store_with_owner().await;
        assert!(issue_token(store.pool(), &owner, 0).await.is_err());
        store.close().await;
    }
}
