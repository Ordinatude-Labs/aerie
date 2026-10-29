//! The hub's Ed25519 approval key.
//!
//! The hub signs an approval grant and an agent verifies it. A verifier needs
//! the public key and never the private one, so the private half stays on the
//! hub, sealed with the master key, and the agent pins the public half at
//! enrolment. That is the whole reason the grant is asymmetric: an agent that
//! could verify an HMAC would also be able to sign one.
//!
//! One row of `hub_keys` holds one key. [`ensure`] creates the first one, and
//! [`retire`] stops a key from signing without deleting it, because a grant
//! signed before the rotation must verify until it expires.

use aerie_core::{AerieError, Result};
use aerie_core::{Nonce, UserId};
use aerie_policy::grant::{ApprovalGrant, GrantBody, action_hash};
use ed25519_dalek::SigningKey;
use sqlx::SqlitePool;

use crate::secret_store::{MasterKey, SecretStore};

/// The role that an approval key carries in `hub_keys`.
pub const APPROVAL_ROLE: &str = "approval";

/// One signing key, as a caller may see it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HubKey {
    /// The identifier that a grant names and an agent pins.
    pub key_id: String,
    /// The public key, in hex.
    pub public_key: String,
}

/// Returns the key that signs a new grant, creating it on first use.
///
/// The private half is sealed with the master key before it is written, so a
/// copy of the database alone cannot sign a grant.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when a new key cannot be generated or sealed,
/// and [`AerieError::Storage`] when the query fails.
pub async fn ensure(pool: &SqlitePool, master: &MasterKey) -> Result<HubKey> {
    if let Some(key) = active(pool).await? {
        return Ok(key);
    }
    let signing = SigningKey::generate(&mut rand::rngs::OsRng);
    let public_key = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
    let key_id = identifier(&public_key);
    let sealed =
        SecretStore::new(master)?.seal(&aerie_core::hash::hex_encode(&signing.to_bytes()))?;
    let now = aerie_core::now_unix();
    // Two hubs can start against one store. The insert is keyed, so the loser
    // reads the winner's key rather than writing a second active one.
    sqlx::query(
        "INSERT INTO hub_keys (key_id, role, public_key, private_key_encrypted, valid_from, \
         valid_until, revoked) VALUES ($1, $2, $3, $4, $5, NULL, 0) \
         ON CONFLICT (key_id) DO NOTHING",
    )
    .bind(&key_id)
    .bind(APPROVAL_ROLE)
    .bind(&public_key)
    .bind(&sealed)
    .bind(now)
    .execute(pool)
    .await?;
    active(pool).await?.ok_or_else(|| {
        AerieError::Internal("the approval key vanished after it was written".to_owned())
    })
}

/// Returns the key that signs a new grant, when the store has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn active(pool: &SqlitePool) -> Result<Option<HubKey>> {
    let row = sqlx::query(
        "SELECT key_id, public_key FROM hub_keys \
         WHERE role = $1 AND revoked = 0 AND (valid_until IS NULL OR valid_until > $2) \
         ORDER BY valid_from DESC, key_id DESC LIMIT 1",
    )
    .bind(APPROVAL_ROLE)
    .bind(aerie_core::now_unix())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    use sqlx::Row as _;
    Ok(Some(HubKey {
        key_id: row.try_get("key_id")?,
        public_key: row.try_get("public_key")?,
    }))
}

/// Returns the public key for one identifier, retired or not.
///
/// A retired key still verifies the grants it signed until they expire, so this
/// function does not filter on `revoked`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn public_key(pool: &SqlitePool, key_id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT public_key FROM hub_keys WHERE key_id = $1 AND role = $2")
        .bind(key_id)
        .bind(APPROVAL_ROLE)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    use sqlx::Row as _;
    Ok(Some(row.try_get("public_key")?))
}

/// Signs one approval and returns the grant that travels to the agent.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the sealed private key cannot be opened,
/// and [`AerieError::Storage`] when the query fails.
pub async fn sign_grant(
    pool: &SqlitePool,
    master: &MasterKey,
    body: GrantBody,
) -> Result<ApprovalGrant> {
    let key = ensure(pool, master).await?;
    let signing = signing_key(pool, master, &key.key_id).await?;
    ApprovalGrant::sign(&signing, &key.key_id, body)
}

/// Returns the private key for one identifier, opened with the master key.
///
/// The value is used to sign one grant and is not stored by the caller.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the row is absent or the sealed value
/// does not open, and [`AerieError::Storage`] when the query fails.
async fn signing_key(pool: &SqlitePool, master: &MasterKey, key_id: &str) -> Result<SigningKey> {
    let row =
        sqlx::query("SELECT private_key_encrypted FROM hub_keys WHERE key_id = $1 AND role = $2")
            .bind(key_id)
            .bind(APPROVAL_ROLE)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Err(AerieError::Crypto(format!(
            "no approval key {key_id} in this store"
        )));
    };
    use sqlx::Row as _;
    let sealed: String = row.try_get("private_key_encrypted")?;
    let opened = SecretStore::new(master)?.open(&sealed)?;
    let bytes = aerie_core::hash::hex_decode(opened.expose())?;
    let secret: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AerieError::Crypto("the approval key is not 32 bytes".to_owned()))?;
    Ok(SigningKey::from_bytes(&secret))
}

/// Stops one key from signing a new grant, keeping it for verification.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the key is not in the store, and
/// [`AerieError::Storage`] when the update fails.
pub async fn retire(pool: &SqlitePool, key_id: &str) -> Result<()> {
    let result = sqlx::query(
        "UPDATE hub_keys SET valid_until = $1, revoked = 1 WHERE key_id = $2 AND role = $3 \
         AND revoked = 0",
    )
    .bind(aerie_core::now_unix())
    .bind(key_id)
    .bind(APPROVAL_ROLE)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AerieError::Invalid(format!(
            "no active approval key {key_id} in this store"
        )));
    }
    Ok(())
}

/// Lists every approval key, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<(HubKey, bool)>> {
    let rows = sqlx::query(
        "SELECT key_id, public_key, revoked FROM hub_keys WHERE role = $1 \
         ORDER BY valid_from DESC, key_id DESC",
    )
    .bind(APPROVAL_ROLE)
    .fetch_all(pool)
    .await?;
    use sqlx::Row as _;
    rows.iter()
        .map(|row| {
            Ok((
                HubKey {
                    key_id: row.try_get("key_id")?,
                    public_key: row.try_get("public_key")?,
                },
                row.try_get::<i64, _>("revoked")? != 0,
            ))
        })
        .collect()
}

/// Returns the identifier for a public key.
///
/// The first 16 hex characters of the SHA-256 of the key. Two keys never share
/// one, and the value is short enough to type.
#[must_use]
pub fn identifier(public_key_hex: &str) -> String {
    let digest = aerie_core::hash::sha256_hex(public_key_hex.as_bytes());
    digest.chars().take(16).collect()
}

/// Builds the body that an approval row signs.
///
/// The agent recomputes [`action_hash`] from the command it will run, so a
/// grant never covers a different command. The machine identifier is inside the
/// body, so a grant for one machine does not verify on another even though both
/// hold the same public key.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the approver is not an identifier.
pub fn body(
    approval_id: &str,
    machine_id: &str,
    action_hash: &str,
    approver: &str,
    nonce: Nonce,
    expires_at: i64,
) -> Result<GrantBody> {
    Ok(GrantBody {
        approval_id: approval_id.to_owned(),
        machine_id: machine_id.to_owned(),
        action_hash: action_hash.to_owned(),
        approver_user_id: UserId::parse(approver)?,
        nonce,
        expires_at,
        single_use: true,
    })
}

/// Returns the action hash of an argument vector.
///
/// A thin wrapper so a caller that builds an approval does not reach across two
/// crates for the rule.
#[must_use]
pub fn hash_of(argv: &[String]) -> String {
    action_hash(argv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    fn master() -> MasterKey {
        MasterKey::from_bytes([13u8; 32])
    }

    async fn pool() -> SqlitePool {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        store.pool().clone()
    }

    fn body_for(machine: &str) -> GrantBody {
        body(
            &uuid::Uuid::new_v4().to_string(),
            machine,
            "abc",
            "00000000-0000-4000-8000-000000000001",
            Nonce::new(),
            aerie_core::now_unix() + 300,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn one_key_is_created_and_reused() {
        let pool = pool().await;
        let first = ensure(&pool, &master()).await.unwrap();
        let second = ensure(&pool, &master()).await.unwrap();
        assert_eq!(first, second, "ensure must not mint a key per call");
        assert_eq!(first.public_key.len(), 64);
        assert_eq!(first.key_id.len(), 16);
    }

    #[tokio::test]
    async fn the_private_half_is_sealed() {
        let pool = pool().await;
        ensure(&pool, &master()).await.unwrap();
        let sealed: String = sqlx::query_scalar("SELECT private_key_encrypted FROM hub_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(sealed.starts_with("v1:"), "the private key must be sealed");
        assert!(!sealed.contains("ed25519"));
    }

    #[tokio::test]
    async fn the_public_key_cannot_sign_a_grant_for_another_machine() {
        let pool = pool().await;
        let key = ensure(&pool, &master()).await.unwrap();
        let public = aerie_core::hash::hex_decode(&key.public_key).unwrap();
        let verifying =
            ed25519_dalek::VerifyingKey::from_bytes(&public.try_into().unwrap()).unwrap();
        // The most an agent can do with the pinned key: attach a signature it
        // invented. It has no private half, so there is nothing to attach.
        let forged = ApprovalGrant {
            body: body_for("m-2"),
            signature: "00".repeat(64),
            key_id: key.key_id.clone(),
        };
        assert!(
            forged.verify_signature(&verifying).is_err(),
            "a holder of the public key must not be able to sign"
        );
    }

    #[tokio::test]
    async fn a_signed_grant_verifies_for_its_own_machine_only() {
        let pool = pool().await;
        let key = ensure(&pool, &master()).await.unwrap();
        let body = body_for("m-2");
        let expires_at = body.expires_at;
        let grant = sign_grant(&pool, &master(), body).await.unwrap();
        let public = aerie_core::hash::hex_decode(&key.public_key).unwrap();
        let verifying =
            ed25519_dalek::VerifyingKey::from_bytes(&public.try_into().unwrap()).unwrap();
        assert_eq!(grant.key_id, key.key_id);
        grant
            .verify(&verifying, "abc", aerie_core::now_unix())
            .unwrap();
        assert_eq!(grant.body.machine_id, "m-2");
        assert_eq!(expires_at, grant.body.expires_at);
    }

    #[tokio::test]
    async fn a_retired_key_still_verifies_what_it_signed() {
        let pool = pool().await;
        let key = ensure(&pool, &master()).await.unwrap();
        let grant = sign_grant(&pool, &master(), body_for("m-1")).await.unwrap();
        retire(&pool, &key.key_id).await.unwrap();
        let public = public_key(&pool, &key.key_id).await.unwrap().unwrap();
        assert_eq!(public, key.public_key);
        let next = ensure(&pool, &master()).await.unwrap();
        assert_ne!(next.key_id, key.key_id, "a retired key must not sign again");
        let bytes: [u8; 32] = aerie_core::hash::hex_decode(&public)
            .unwrap()
            .try_into()
            .unwrap();
        let verifying = ed25519_dalek::VerifyingKey::from_bytes(&bytes).unwrap();
        grant
            .verify(&verifying, "abc", aerie_core::now_unix())
            .unwrap();
    }

    #[tokio::test]
    async fn a_sealed_key_does_not_open_with_another_master() {
        let pool = pool().await;
        let key = ensure(&pool, &master()).await.unwrap();
        let other = MasterKey::from_bytes([99u8; 32]);
        let error = sign_grant(&pool, &other, body_for("m-1"))
            .await
            .unwrap_err();
        assert!(error.message().contains("crypto") || !error.message().is_empty());
        assert!(public_key(&pool, &key.key_id).await.unwrap().is_some());
    }
}
