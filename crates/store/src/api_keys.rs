//! API keys for the OpenAI-compatible endpoint.
//!
//! A key is 32 random bytes, so a single SHA-256 is enough and Argon2id would
//! only slow down the hub on every request. This follows the same rule as
//! [`crate::enrolment`]: the plaintext leaves the hub exactly once, and the
//! row keeps a hash.
//!
//! A key is not a one-time token. It stays valid until a user revokes it, and
//! each successful check records `last_used_at`.

use aerie_core::hash::{hex_encode, sha256};
use aerie_core::{AerieError, Result, now_unix};
use rand::RngCore;
use sqlx::{AnyPool, Row};

/// The number of random bytes in a key.
pub const KEY_BYTES: usize = 32;

/// The prefix on every key, so a leaked key is recognisable.
pub const KEY_PREFIX: &str = "aerie-";

/// The number of characters of the token that the hint shows.
const HINT_CHARS: usize = 12;

/// A key that the hub issues once and stores only as a hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issued {
    /// The row identifier.
    pub id: String,
    /// The plaintext token. The hub shows it once and keeps no copy.
    pub token: String,
    /// A short prefix of the token for the UI, so a user can tell two keys apart.
    pub hint: String,
}

/// Returns a fresh random value as unpadded base64url.
///
/// The workspace has no base64 crate and this module needs one encoding only,
/// so the encoder lives here. The alphabet is the URL-safe one from RFC 4648:
/// `-` and `_` replace `+` and `/`, and there is no `=` padding.
#[must_use]
pub fn random_token() -> String {
    format!("{KEY_PREFIX}{}", random_value())
}

/// Returns a fresh random value as unpadded base64url, with no prefix.
///
/// A token that is not an API key uses this: the prefix marks a kind of secret,
/// and a secret that carries the wrong mark is one that a reader will look up in
/// the wrong table.
#[must_use]
pub fn random_value() -> String {
    let mut bytes = [0u8; KEY_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64url_encode(&bytes)
}

/// Returns the unpadded base64url form of `bytes`.
fn base64url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut group = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            group |= u32::from(*byte) << (16 - 8 * index);
        }
        out.push(char::from(ALPHABET[((group >> 18) & 0x3f) as usize]));
        out.push(char::from(ALPHABET[((group >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(ALPHABET[((group >> 6) & 0x3f) as usize]));
        }
        if chunk.len() > 2 {
            out.push(char::from(ALPHABET[(group & 0x3f) as usize]));
        }
    }
    out
}

/// Returns the stored hash of a token.
#[must_use]
pub fn hash_token(token: &str) -> String {
    hex_encode(&sha256(token.as_bytes()))
}

/// Issues one API key for a user.
///
/// The token is returned to the caller and never stored. Only its hash and a
/// short hint reach the database.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the label is empty, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn issue(pool: &AnyPool, user_id: &str, label: &str) -> Result<Issued> {
    issue_with(pool, user_id, label, false).await
}

/// Issues a key, with the admin role when it is asked for.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn issue_with(pool: &AnyPool, user_id: &str, label: &str, admin: bool) -> Result<Issued> {
    let label = label.trim();
    if label.is_empty() {
        return Err(AerieError::Invalid("an API key needs a label".to_owned()));
    }
    let token = random_token();
    let id = uuid::Uuid::new_v4().to_string();
    let hint = token.chars().take(HINT_CHARS).collect::<String>();
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, label, hint, secret_hash, created_at, admin) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(label)
    .bind(&hint)
    .bind(hash_token(&token))
    .bind(now_unix())
    .bind(i64::from(admin))
    .execute(pool)
    .await?;
    Ok(Issued { id, token, hint })
}

/// A key that matched a token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verified {
    /// The key row identifier, so a caller can name the key it met.
    pub key_id: String,
    /// The user that the key belongs to.
    pub user_id: String,
    /// The models this key may ask for. Empty means any.
    pub models: Vec<String>,
    /// The machines a tool call from this key may target. Empty means any.
    pub machines: Vec<String>,
    /// True when the key may read the admin surface.
    pub admin: bool,
}

/// Returns the key and its user when the token matches a live key.
///
/// A wrong, unknown, or revoked token returns `Ok(None)`, never an error, so a
/// caller cannot tell the cases apart. A match records `last_used_at`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query or the update fails.
pub async fn verify(pool: &AnyPool, token: &str) -> Result<Option<Verified>> {
    let computed = hash_token(token);
    let row = sqlx::query(
        "SELECT id, user_id, secret_hash, models_json, machines_json, admin FROM api_keys \
         WHERE secret_hash = $1 AND revoked_at IS NULL",
    )
    .bind(&computed)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id: String = row.try_get("id")?;
    let user_id: String = row.try_get("user_id")?;
    let stored: String = row.try_get("secret_hash")?;
    if !constant_time_eq(stored.as_bytes(), computed.as_bytes()) {
        return Ok(None);
    }
    sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
        .bind(now_unix())
        .bind(&id)
        .execute(pool)
        .await?;
    let models: Option<String> = row.try_get("models_json")?;
    let machines: Option<String> = row.try_get("machines_json")?;
    Ok(Some(Verified {
        key_id: id,
        user_id,
        models: parse_list(models.as_deref())?,
        machines: parse_list(machines.as_deref())?,
        admin: row.try_get::<i64, _>("admin")? == 1,
    }))
}

/// Reads a stored list, which is either NULL or a JSON array of strings.
fn parse_list(text: Option<&str>) -> Result<Vec<String>> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    serde_json::from_str(text).map_err(|e| AerieError::Storage(format!("api key scope: {e}")))
}

/// Sets what one key may ask for.
///
/// An empty list clears that limit.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty entry, and [`AerieError::NotFound`]
/// for an unknown key.
pub async fn set_scopes(
    pool: &AnyPool,
    id: &str,
    models: &[String],
    machines: &[String],
) -> Result<()> {
    for entry in models.iter().chain(machines.iter()) {
        if entry.trim().is_empty() {
            return Err(AerieError::Invalid(
                "a scope holds an empty entry".to_owned(),
            ));
        }
    }
    let models_json = (!models.is_empty())
        .then(|| serde_json::to_string(models))
        .transpose()
        .map_err(|e| AerieError::Storage(format!("api key scope: {e}")))?;
    let machines_json = (!machines.is_empty())
        .then(|| serde_json::to_string(machines))
        .transpose()
        .map_err(|e| AerieError::Storage(format!("api key scope: {e}")))?;
    let result =
        sqlx::query("UPDATE api_keys SET models_json = $1, machines_json = $2 WHERE id = $3")
            .bind(models_json)
            .bind(machines_json)
            .bind(id)
            .execute(pool)
            .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("api key {id}")));
    }
    Ok(())
}

/// Revokes one key.
///
/// A key that is already revoked keeps its first revocation time, so this call
/// is safe to repeat.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown key, and
/// [`AerieError::Storage`] when the update fails.
pub async fn revoke(pool: &AnyPool, id: &str) -> Result<()> {
    let result =
        sqlx::query("UPDATE api_keys SET revoked_at = COALESCE(revoked_at, $1) WHERE id = $2")
            .bind(now_unix())
            .bind(id)
            .execute(pool)
            .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("API key {id}")));
    }
    Ok(())
}

/// Lists every key as its identifier, label, hint, and revocation time.
///
/// The order is oldest first, so the list is stable between calls.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Key>> {
    let rows = sqlx::query(
        "SELECT k.id, k.label, k.hint, k.revoked_at, u.username AS owner \
         FROM api_keys k LEFT JOIN users u ON u.id = k.user_id \
         ORDER BY k.created_at ASC, k.id ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut keys = Vec::with_capacity(rows.len());
    for row in rows {
        keys.push(Key {
            id: row.try_get("id")?,
            label: row.try_get("label")?,
            hint: row.try_get("hint")?,
            revoked_at: row.try_get("revoked_at")?,
            // A key whose account was removed by hand has no owner to name.
            owner: row.try_get("owner")?,
        });
    }
    Ok(keys)
}

/// One key, as the list shows it. It never holds the token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Key {
    /// The identifier.
    pub id: String,
    /// The label a person gave it.
    pub label: String,
    /// The first characters of the token, so a person can tell two apart.
    pub hint: String,
    /// When it was revoked, if it was.
    pub revoked_at: Option<i64>,
    /// The account it spends for, when that account still exists.
    pub owner: Option<String>,
}

/// Compares two byte slices without an early exit on the first difference.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_owner() -> (crate::Store, String) {
        let store = crate::Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        (store, owner.user_id.to_string())
    }

    #[test]
    fn a_base64url_encoder_has_no_padding() {
        // The vectors are from RFC 4648 section 10, in the URL-safe alphabet.
        assert_eq!(base64url_encode(b""), "");
        assert_eq!(base64url_encode(b"f"), "Zg");
        assert_eq!(base64url_encode(b"fo"), "Zm8");
        assert_eq!(base64url_encode(b"foo"), "Zm9v");
        assert_eq!(base64url_encode(b"foob"), "Zm9vYg");
        assert_eq!(base64url_encode(b"fooba"), "Zm9vYmE");
        assert_eq!(base64url_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url_encode(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn a_token_has_the_prefix_and_the_full_length() {
        let token = random_token();
        // 32 bytes need 43 characters without padding, plus the prefix.
        assert!(token.starts_with(KEY_PREFIX));
        assert_eq!(token.len(), KEY_PREFIX.len() + 43);
        assert_ne!(token, random_token());
    }

    #[tokio::test]
    async fn an_issued_key_verifies_and_records_the_use() {
        let (store, user_id) = store_with_owner().await;
        let issued = issue(store.pool(), &user_id, "CI").await.unwrap();
        assert!(issued.token.starts_with(KEY_PREFIX));
        assert_eq!(
            issued.hint,
            issued.token.chars().take(12).collect::<String>()
        );

        let first = verify(store.pool(), &issued.token).await.unwrap().unwrap();
        assert_eq!(first.user_id, user_id);
        assert_eq!(first.key_id, issued.id);
        let used: Option<i64> =
            sqlx::query_scalar("SELECT last_used_at FROM api_keys WHERE id = $1")
                .bind(&issued.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert!(used.is_some());

        assert_eq!(
            verify(store.pool(), &issued.token)
                .await
                .unwrap()
                .map(|verified| verified.user_id),
            Some(user_id)
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_key_does_not_verify() {
        let (store, user_id) = store_with_owner().await;
        let issued = issue(store.pool(), &user_id, "CI").await.unwrap();
        revoke(store.pool(), &issued.id).await.unwrap();
        assert_eq!(verify(store.pool(), &issued.token).await.unwrap(), None);
        store.close().await;
    }

    #[tokio::test]
    async fn a_wrong_key_is_none_and_not_an_error() {
        let (store, user_id) = store_with_owner().await;
        let _issued = issue(store.pool(), &user_id, "CI").await.unwrap();
        assert_eq!(verify(store.pool(), &random_token()).await.unwrap(), None);
        assert_eq!(verify(store.pool(), "aerie-unknown").await.unwrap(), None);
        assert_eq!(verify(store.pool(), "").await.unwrap(), None);
        store.close().await;
    }

    #[tokio::test]
    async fn the_stored_value_is_a_hash_not_the_token() {
        let (store, user_id) = store_with_owner().await;
        let issued = issue(store.pool(), &user_id, "CI").await.unwrap();
        let stored: String = sqlx::query_scalar("SELECT secret_hash FROM api_keys WHERE id = $1")
            .bind(&issued.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_ne!(stored, issued.token);
        assert_eq!(stored, hash_token(&issued.token));
        assert_eq!(stored.len(), 64);
        assert!(stored.bytes().all(|byte| byte.is_ascii_hexdigit()));
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_label_is_refused() {
        let (store, user_id) = store_with_owner().await;
        assert!(issue(store.pool(), &user_id, "  ").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_spends_for_the_account_it_was_issued_for() {
        // Team accounts made this possible: a key is issued for one person, so a
        // request that arrives with it is attributed to that person and not to
        // whoever happens to be the installation's owner.
        let (store, _owner) = store_with_owner().await;
        let account = crate::users::create(
            store.pool(),
            "jesse",
            "a long password 1",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let issued = issue(store.pool(), &account.id, "jesse-key").await.unwrap();
        let verified = verify(store.pool(), &issued.token).await.unwrap().unwrap();
        assert_eq!(verified.user_id, account.id);
        assert_ne!(
            verified.user_id,
            crate::current_owner(store.pool())
                .await
                .unwrap()
                .user_id
                .to_string(),
            "the key answers for its own account"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_list_shows_the_key_and_its_revocation() {
        let (store, user_id) = store_with_owner().await;
        let issued = issue(store.pool(), &user_id, "CI").await.unwrap();
        let keys = list(store.pool()).await.unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].id, issued.id);
        assert_eq!(keys[0].label, "CI");
        assert_eq!(keys[0].hint, issued.hint);
        assert_eq!(keys[0].revoked_at, None);
        assert_eq!(
            keys[0].owner.as_deref(),
            Some("owner"),
            "a key names the account it spends for"
        );

        revoke(store.pool(), &issued.id).await.unwrap();
        revoke(store.pool(), &issued.id).await.unwrap();
        let keys = list(store.pool()).await.unwrap();
        assert!(keys[0].revoked_at.is_some());
        store.close().await;
    }

    #[tokio::test]
    async fn revoking_an_unknown_key_is_not_found() {
        let (store, _user_id) = store_with_owner().await;
        assert!(revoke(store.pool(), "missing").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn an_admin_key_verifies_and_carries_its_role() {
        // The insert that gained the admin column put the flag in the wrong position
        // first, so every key it issued failed to verify. A round trip is the only
        // thing that catches that: the column list and the binds have to agree.
        let (store, user_id) = store_with_owner().await;
        let plain = issue(store.pool(), &user_id, "chat").await.unwrap();
        let admin = issue_with(store.pool(), &user_id, "ui", true)
            .await
            .unwrap();

        let verified = verify(store.pool(), &plain.token).await.unwrap().unwrap();
        assert_eq!(verified.key_id, plain.id);
        assert!(!verified.admin);

        let verified = verify(store.pool(), &admin.token).await.unwrap().unwrap();
        assert_eq!(verified.key_id, admin.id);
        assert!(verified.admin, "the admin role has to survive the insert");
        store.close().await;
    }
}
