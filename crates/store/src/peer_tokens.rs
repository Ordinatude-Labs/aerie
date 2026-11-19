//! The bearer tokens this hub holds for a paired installation's provider (ADR 0050).
//!
//! A token arrives once, in the peer's `access.decision`, and is sealed with this hub's master key
//! before the row exists. [`find`] answers the router's question — "is there a token for this model
//! and purpose?" — and returns the sealed value for the caller to open at the moment of the call.
//!
//! A newer decision for the same peer and provider revokes the older row: the paying hub rotated,
//! and presenting an old token would only earn a refusal.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

use crate::grants::Purpose;

/// One token this hub may present to a peer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Token {
    /// The row identifier.
    pub id: String,
    /// The peer's local row identifier.
    pub peer_hub_id: String,
    /// Its fingerprint.
    pub peer_fingerprint: String,
    /// The grant on the paying hub.
    pub grant_id: String,
    /// The provider's name there.
    pub provider: String,
    /// The models it allows.
    pub models: Vec<String>,
    /// The purposes it allows; empty allows every purpose.
    pub purposes: Vec<String>,
    /// When it stops being usable.
    pub expires_at: i64,
}

/// One token to store.
#[derive(Clone, Copy, Debug)]
pub struct NewToken<'a> {
    /// The peer's local row identifier.
    pub peer_hub_id: &'a str,
    /// Its fingerprint.
    pub peer_fingerprint: &'a str,
    /// The grant on the paying hub.
    pub grant_id: &'a str,
    /// The provider's name there.
    pub provider: &'a str,
    /// The models it allows.
    pub models: &'a [String],
    /// The purposes it allows.
    pub purposes: &'a [Purpose],
    /// The sealed token.
    pub sealed: &'a str,
    /// When it stops being usable.
    pub expires_at: i64,
}

/// Stores one token, revoking the older token for the same peer and provider.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty sealed value or expiry in the past, and
/// [`AerieError::Storage`] when a write fails.
pub async fn store(pool: &AnyPool, new: &NewToken<'_>) -> Result<String> {
    if new.sealed.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a token arrives sealed and non-empty".to_owned(),
        ));
    }
    let now = now_unix();
    if new.expires_at <= now {
        return Err(AerieError::Invalid(
            "a token that has already expired is not stored".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE peer_tokens SET state = 'revoked' \
         WHERE peer_hub_id = $1 AND provider = $2 AND state = 'active'",
    )
    .bind(new.peer_hub_id)
    .bind(new.provider)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO peer_tokens \
         (id, peer_hub_id, peer_fingerprint, grant_id, provider, models_json, purposes_json, \
          sealed_token, expires_at, state, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'active', $10)",
    )
    .bind(&id)
    .bind(new.peer_hub_id)
    .bind(new.peer_fingerprint)
    .bind(new.grant_id)
    .bind(new.provider)
    .bind(serde_json::to_string(new.models).unwrap_or_else(|_| "[]".to_owned()))
    .bind(
        serde_json::to_string(
            &new.purposes
                .iter()
                .map(|purpose| purpose.as_str())
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".to_owned()),
    )
    .bind(new.sealed)
    .bind(new.expires_at)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Returns the active token that allows a model and purpose, with its sealed value.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn find(
    pool: &AnyPool,
    model: &str,
    purpose: Purpose,
    now: i64,
) -> Result<Option<(Token, String)>> {
    let rows = sqlx::query(
        "SELECT id, peer_hub_id, peer_fingerprint, grant_id, provider, models_json, \
                purposes_json, sealed_token, expires_at FROM peer_tokens \
         WHERE state = 'active' AND expires_at > $1 ORDER BY created_at DESC, id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let token = row_to_token(row)?;
        if !token.models.iter().any(|allowed| allowed == model) {
            continue;
        }
        if !token.purposes.is_empty()
            && !token
                .purposes
                .iter()
                .any(|allowed| allowed == purpose.as_str())
        {
            continue;
        }
        let sealed: String = row.try_get("sealed_token")?;
        return Ok(Some((token, sealed)));
    }
    Ok(None)
}

/// Returns the newest active token that allows a purpose, with its sealed value.
///
/// The router uses this when the call names no model: a forwarded call needs one, and the token's
/// own allowlist is the smallest claim it can make. The first model in the token's list is used.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn first_active(
    pool: &AnyPool,
    purpose: Purpose,
    now: i64,
) -> Result<Option<(Token, String)>> {
    let rows = sqlx::query(
        "SELECT id, peer_hub_id, peer_fingerprint, grant_id, provider, models_json, \
                purposes_json, sealed_token, expires_at FROM peer_tokens \
         WHERE state = 'active' AND expires_at > $1 ORDER BY created_at DESC, id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let token = row_to_token(row)?;
        if !token.purposes.is_empty()
            && !token
                .purposes
                .iter()
                .any(|allowed| allowed == purpose.as_str())
        {
            continue;
        }
        if token.models.is_empty() {
            continue;
        }
        let sealed: String = row.try_get("sealed_token")?;
        return Ok(Some((token, sealed)));
    }
    Ok(None)
}

/// Returns every active token, for a read that tells a person what this hub may use.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn active(pool: &AnyPool, now: i64) -> Result<Vec<Token>> {
    let rows = sqlx::query(
        "SELECT id, peer_hub_id, peer_fingerprint, grant_id, provider, models_json, \
                purposes_json, sealed_token, expires_at FROM peer_tokens \
         WHERE state = 'active' AND expires_at > $1 ORDER BY provider, id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_token).collect()
}

/// Revokes every token for one grant, when the peer says the allowance is gone.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn revoke_grant(pool: &AnyPool, grant_id: &str) -> Result<u64> {
    let changed = sqlx::query(
        "UPDATE peer_tokens SET state = 'revoked' WHERE grant_id = $1 AND state = 'active'",
    )
    .bind(grant_id)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected())
}

fn row_to_token(row: &sqlx::any::AnyRow) -> Result<Token> {
    Ok(Token {
        id: row.try_get("id")?,
        peer_hub_id: row.try_get("peer_hub_id")?,
        peer_fingerprint: row.try_get("peer_fingerprint")?,
        grant_id: row.try_get("grant_id")?,
        provider: row.try_get("provider")?,
        models: serde_json::from_str(&row.try_get::<String, _>("models_json")?).unwrap_or_default(),
        purposes: serde_json::from_str(&row.try_get::<String, _>("purposes_json")?)
            .unwrap_or_default(),
        expires_at: row.try_get("expires_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration::tests::fixture;

    fn new<'a>(
        peer: &'a str,
        fingerprint: &'a str,
        provider: &'a str,
        models: &'a [String],
    ) -> NewToken<'a> {
        NewToken {
            peer_hub_id: peer,
            peer_fingerprint: fingerprint,
            grant_id: "grant-1",
            provider,
            models,
            purposes: &[Purpose::General],
            sealed: "sealed-token",
            expires_at: now_unix() + 3_600,
        }
    }

    #[tokio::test]
    async fn a_token_is_found_for_its_model_and_a_newer_one_replaces_it() {
        let fixture = fixture().await;
        let first = store(
            fixture.store.pool(),
            &new(
                &fixture.peer,
                &fixture.fingerprint,
                "local",
                &fixture.models,
            ),
        )
        .await
        .unwrap();
        let (token, sealed) = find(fixture.store.pool(), "small", Purpose::General, now_unix())
            .await
            .unwrap()
            .expect("a token");
        assert_eq!(token.id, first);
        assert_eq!(sealed, "sealed-token");
        // A model it does not allow, and a purpose it does not allow, are not answers.
        assert!(
            find(fixture.store.pool(), "large", Purpose::General, now_unix())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            find(
                fixture.store.pool(),
                "small",
                Purpose::Verification,
                now_unix()
            )
            .await
            .unwrap()
            .is_none()
        );

        let second = store(
            fixture.store.pool(),
            &new(
                &fixture.peer,
                &fixture.fingerprint,
                "local",
                &fixture.models,
            ),
        )
        .await
        .unwrap();
        let active = super::active(fixture.store.pool(), now_unix())
            .await
            .unwrap();
        assert_eq!(active.len(), 1, "the rotation left the old token active");
        assert_eq!(active[0].id, second);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_grant_removes_its_tokens_and_an_expired_one_is_not_stored() {
        let fixture = fixture().await;
        store(
            fixture.store.pool(),
            &new(
                &fixture.peer,
                &fixture.fingerprint,
                "local",
                &fixture.models,
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            revoke_grant(fixture.store.pool(), "grant-1").await.unwrap(),
            1
        );
        assert!(
            find(fixture.store.pool(), "small", Purpose::General, now_unix())
                .await
                .unwrap()
                .is_none()
        );
        let mut expired = new(
            &fixture.peer,
            &fixture.fingerprint,
            "local",
            &fixture.models,
        );
        expired.expires_at = now_unix() - 1;
        assert!(store(fixture.store.pool(), &expired).await.is_err());
        fixture.store.close().await;
    }
}
