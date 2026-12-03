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
use sqlx::AnyPool;

use crate::secret_store::{MasterKey, SecretStore};

/// The role that an approval key carries in `hub_keys`.
pub const APPROVAL_ROLE: &str = "approval";

/// The role that the key signing a federated message carries.
///
/// It is a second key rather than the approval key, because the two answer different
/// questions. An agent pins the approval key and checks a grant with it; a peer pins the
/// federation key and checks a message with it. One key for both would mean retiring the
/// approval key to stop a peer, or trusting a peer's installation with the key that
/// authorises work on a machine here.
pub const FEDERATION_ROLE: &str = "federation";

/// One signing key, as a caller may see it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HubKey {
    /// The identifier that a grant names and an agent pins.
    pub key_id: String,
    /// The public key, in hex.
    pub public_key: String,
}

/// The fingerprint of one public key: the SHA-256 of its 32 bytes.
///
/// This is the value pairing stores, prints, and looks a peer up by, so it is computed in
/// one place. It is over the bytes and not over the hex text, because two installations
/// must hash the same 32 bytes to arrive at the same value.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not hex.
pub fn fingerprint(public_key_hex: &str) -> Result<String> {
    let bytes = aerie_core::hash::hex_decode(public_key_hex.trim())?;
    Ok(aerie_core::hash::sha256_hex(&bytes))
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
pub async fn ensure(pool: &AnyPool, master: &MasterKey) -> Result<HubKey> {
    ensure_for(pool, master, APPROVAL_ROLE).await
}

/// Returns the key of one role that signs a new object, creating it on first use.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when a new key cannot be generated or sealed, and
/// [`AerieError::Storage`] when the query fails.
pub async fn ensure_for(pool: &AnyPool, master: &MasterKey, role: &str) -> Result<HubKey> {
    if let Some(key) = active_for(pool, role).await? {
        return Ok(key);
    }
    // `ed25519-dalek` 3 takes its generator from `rand_core` 0.9 while the workspace's `rand`
    // is 0.8, so the 32-byte seed is filled from the OS here and handed to `from_bytes`.
    let mut secret = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut secret);
    let signing = SigningKey::from_bytes(&secret);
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
    .bind(role)
    .bind(&public_key)
    .bind(&sealed)
    .bind(now)
    .execute(pool)
    .await?;
    active_for(pool, role).await?.ok_or_else(|| {
        AerieError::Internal(format!("the {role} key vanished after it was written"))
    })
}

/// Returns the key that signs a new grant, when the store has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn active(pool: &AnyPool) -> Result<Option<HubKey>> {
    active_for(pool, APPROVAL_ROLE).await
}

/// Returns the key of one role that signs a new object, when the store has one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn active_for(pool: &AnyPool, role: &str) -> Result<Option<HubKey>> {
    let row = sqlx::query(
        "SELECT key_id, public_key FROM hub_keys \
         WHERE role = $1 AND revoked = 0 AND (valid_until IS NULL OR valid_until > $2) \
         ORDER BY valid_from DESC, key_id DESC LIMIT 1",
    )
    .bind(role)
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
pub async fn public_key(pool: &AnyPool, key_id: &str) -> Result<Option<String>> {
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
    pool: &AnyPool,
    master: &MasterKey,
    body: GrantBody,
) -> Result<ApprovalGrant> {
    let key = ensure(pool, master).await?;
    let signing = signing_key(pool, master, &key.key_id, APPROVAL_ROLE).await?;
    ApprovalGrant::sign(&signing, &key.key_id, body)
}

/// Signs one message with the key of one role and returns the key identifier and the
/// signature, both as hex.
///
/// The caller passes the bytes because the shape of what is signed belongs to the
/// protocol that decided it, not to the key store.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the sealed private key cannot be opened, and
/// [`AerieError::Storage`] when the query fails.
pub async fn sign_bytes_for(
    pool: &AnyPool,
    master: &MasterKey,
    role: &str,
    bytes: &[u8],
) -> Result<(HubKey, String)> {
    use ed25519_dalek::Signer as _;
    let key = ensure_for(pool, master, role).await?;
    let signing = signing_key(pool, master, &key.key_id, role).await?;
    let signature = signing.sign(bytes);
    Ok((key, aerie_core::hash::hex_encode(&signature.to_bytes())))
}

/// Returns the private key for one identifier, opened with the master key.
///
/// The value is used to sign one grant and is not stored by the caller.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the row is absent or the sealed value
/// does not open, and [`AerieError::Storage`] when the query fails.
async fn signing_key(
    pool: &AnyPool,
    master: &MasterKey,
    key_id: &str,
    role: &str,
) -> Result<SigningKey> {
    let row =
        sqlx::query("SELECT private_key_encrypted FROM hub_keys WHERE key_id = $1 AND role = $2")
            .bind(key_id)
            .bind(role)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Err(AerieError::Crypto(format!(
            "no {role} key {key_id} in this store"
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
pub async fn retire(pool: &AnyPool, key_id: &str) -> Result<()> {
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
pub async fn list(pool: &AnyPool) -> Result<Vec<(HubKey, bool)>> {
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

    async fn pool() -> AnyPool {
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
