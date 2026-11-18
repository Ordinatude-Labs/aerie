//! Peer provider grants: a provider shared with another installation (ADR 0050).
//!
//! A local grant names a team or a member on this hub. A peer grant names a peer installation,
//! and the peer presents a one-time token with each forwarded call. The grantor is the provider's
//! owner, the caps are hard, and the expiry is in the future; the rules are [`crate::grants`]'
//! rules, with a peer where the member would be.
//!
//! [`mint`] returns the plaintext token exactly once and stores its SHA-256. [`verify`] is what the
//! forwarding endpoint asks with the bearer value, and [`charge`] is the write half that keeps a
//! cap from being passed by two calls that both read the old total.

use aerie_core::{AerieError, Result, now_unix};
use sha2::{Digest, Sha256};
use sqlx::{AnyPool, Row};

use crate::grants::{Caps, Purpose, Usage};

/// One peer grant, as the forwarding endpoint reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Grant {
    /// The grant identifier.
    pub id: String,
    /// The account that pays.
    pub grantor_user_id: String,
    /// The peer installation.
    pub peer_hub_id: String,
    /// The peer's signing-key fingerprint, which names it on every message.
    pub peer_fingerprint: String,
    /// The member the peer said is asking.
    pub peer_member: String,
    /// The provider it opens.
    pub provider_id: String,
    /// The models it allows.
    pub models: Vec<String>,
    /// The purposes it allows; empty allows every purpose.
    pub purposes: Vec<String>,
    /// The caps.
    pub caps: Caps,
    /// When it stops being usable.
    pub expires_at: i64,
    /// True once it is revoked.
    pub revoked: bool,
}

/// One peer grant to mint.
#[derive(Clone, Copy, Debug)]
pub struct NewGrant<'a> {
    /// The provider's owner.
    pub grantor: &'a str,
    /// The peer installation.
    pub peer_hub_id: &'a str,
    /// Its signing-key fingerprint.
    pub peer_fingerprint: &'a str,
    /// The member the peer names.
    pub peer_member: &'a str,
    /// The provider, by name.
    pub provider_name: &'a str,
    /// The models it allows.
    pub models: &'a [String],
    /// The purposes it allows; empty allows every purpose.
    pub purposes: &'a [Purpose],
    /// At least one hard cap.
    pub caps: Caps,
    /// When it stops being usable.
    pub expires_at: i64,
}

/// Mints one peer grant and returns its identifier and the plaintext token, once.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for no cap, an expiry that is not in the future, no model, a
/// provider that another account owns or that is disabled, or a model the provider does not serve,
/// and [`AerieError::Storage`] when the insert fails.
pub async fn mint(pool: &AnyPool, new: &NewGrant<'_>) -> Result<(String, String)> {
    if !new.caps.any() {
        return Err(AerieError::Invalid(
            "a peer grant needs at least one cap; an uncapped grant is a decision nobody revisits"
                .to_owned(),
        ));
    }
    if new.expires_at <= now_unix() {
        return Err(AerieError::Invalid(
            "a peer grant needs an expiry in the future".to_owned(),
        ));
    }
    if new.models.is_empty() {
        return Err(AerieError::Invalid(
            "a peer grant names at least one model".to_owned(),
        ));
    }
    if new.peer_fingerprint.trim().is_empty() || new.peer_hub_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a peer grant names the installation and the fingerprint it was paired with".to_owned(),
        ));
    }
    let provider = match crate::providers::resolve(pool, Some(new.grantor), new.provider_name).await
    {
        Ok(provider) => provider,
        Err(error) => {
            // Tell an owner apart from a stranger: the sentence a person can act on is that the
            // provider exists and belongs to somebody else.
            if crate::providers::all(pool)
                .await?
                .iter()
                .any(|provider| provider.name == new.provider_name)
            {
                return Err(AerieError::Invalid(format!(
                    "the provider {:?} belongs to another account, or to the installation",
                    new.provider_name
                )));
            }
            return Err(error);
        }
    };
    if provider.owner_user_id.as_deref() != Some(new.grantor) {
        return Err(AerieError::Invalid(format!(
            "the provider {:?} belongs to another account, or to the installation",
            new.provider_name
        )));
    }
    if !provider.enabled {
        return Err(AerieError::Invalid(format!(
            "the provider {:?} is disabled",
            new.provider_name
        )));
    }
    for model in new.models {
        if !provider.models.contains(model) {
            return Err(AerieError::Invalid(format!(
                "the provider {:?} does not serve {model:?}",
                new.provider_name
            )));
        }
    }
    let token = format!("aerie-peer-{}", crate::api_keys::random_value());
    let hash = crate::api_keys::hash_token(&token);
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO peer_grants \
         (id, grantor_user_id, peer_hub_id, peer_fingerprint, peer_member, provider_id, \
          allowed_models_json, purposes_json, token_cap_day, token_cap_month, \
          cost_cap_month_micros, token_hash, expires_at, state, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'active', $14)",
    )
    .bind(&id)
    .bind(new.grantor)
    .bind(new.peer_hub_id.trim())
    .bind(new.peer_fingerprint.trim())
    .bind(new.peer_member.trim())
    .bind(&provider.id)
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
    .bind(new.caps.tokens_per_day)
    .bind(new.caps.tokens_per_month)
    .bind(new.caps.micros_per_month)
    .bind(&hash)
    .bind(new.expires_at)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok((id, token))
}

/// Returns the active grant a bearer token names, or `None`.
///
/// The comparison is by hash and the row must be active and unexpired. A token is never stored or
/// returned in plaintext after [`mint`].
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn verify(pool: &AnyPool, token: &str) -> Result<Option<Grant>> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(None);
    }
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    let row = sqlx::query(
        "SELECT id, grantor_user_id, peer_hub_id, peer_fingerprint, peer_member, provider_id, \
         allowed_models_json, purposes_json, token_cap_day, token_cap_month, \
         cost_cap_month_micros, expires_at, state FROM peer_grants \
         WHERE token_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let grant = row_to_grant(&row)?;
    if grant.revoked || grant.expires_at <= now_unix() {
        return Ok(None);
    }
    Ok(Some(grant))
}

/// Returns the peer grants a grantor made, newest first.
///
/// The token hash is not in this shape, so a listing can never print a usable credential.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn granted(pool: &AnyPool, grantor: &str) -> Result<Vec<Grant>> {
    let rows = sqlx::query(
        "SELECT id, grantor_user_id, peer_hub_id, peer_fingerprint, peer_member, provider_id, \
         allowed_models_json, purposes_json, token_cap_day, token_cap_month, \
         cost_cap_month_micros, expires_at, state FROM peer_grants \
         WHERE grantor_user_id = $1 ORDER BY created_at DESC, id",
    )
    .bind(grantor)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_grant).collect()
}

/// Revokes one peer grant.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the grantor has no such active grant.
pub async fn revoke(pool: &AnyPool, grantor: &str, grant_id: &str) -> Result<()> {
    let changed = sqlx::query(
        "UPDATE peer_grants SET state = 'revoked', revoked_at = $3 \
         WHERE id = $1 AND grantor_user_id = $2 AND state = 'active'",
    )
    .bind(grant_id)
    .bind(grantor)
    .bind(now_unix())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!(
            "an active peer grant {grant_id} of this account"
        )));
    }
    Ok(())
}

/// Adds one forwarded call's tokens and cost to a grant, refusing a cap that would pass.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the addition passes a cap, leaving the usage
/// unchanged, and [`AerieError::NotFound`] when the grant is not there.
pub async fn charge(
    pool: &AnyPool,
    grant_id: &str,
    day: &str,
    tokens: i64,
    micros: i64,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    crate::grants::charge_usage(
        &mut tx,
        "peer_grants",
        "peer_grant_usage",
        grant_id,
        day,
        tokens,
        micros,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The usage a cap check reads, for a test and for a future window.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn usage(pool: &AnyPool, grant_id: &str, day: &str) -> Result<Usage> {
    crate::grants::usage_of_table(pool, "peer_grant_usage", grant_id, day).await
}

fn row_to_grant(row: &sqlx::any::AnyRow) -> Result<Grant> {
    Ok(Grant {
        id: row.try_get("id")?,
        grantor_user_id: row.try_get("grantor_user_id")?,
        peer_hub_id: row.try_get("peer_hub_id")?,
        peer_fingerprint: row.try_get("peer_fingerprint")?,
        peer_member: row.try_get("peer_member")?,
        provider_id: row.try_get("provider_id")?,
        models: serde_json::from_str(&row.try_get::<String, _>("allowed_models_json")?)
            .unwrap_or_default(),
        purposes: serde_json::from_str(&row.try_get::<String, _>("purposes_json")?)
            .unwrap_or_default(),
        caps: Caps {
            tokens_per_day: row.try_get("token_cap_day")?,
            tokens_per_month: row.try_get("token_cap_month")?,
            micros_per_month: row.try_get("cost_cap_month_micros")?,
        },
        expires_at: row.try_get("expires_at")?,
        revoked: row.try_get::<String, _>("state")? != "active",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn fixture() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let owner = owner.user_id.to_string();
        crate::providers::add(
            store.pool(),
            Some(&owner),
            "local",
            crate::providers::Kind::OpenAICompatible,
            "http://127.0.0.1:11434",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        (store, owner)
    }

    #[tokio::test]
    async fn a_peer_grant_mints_a_token_that_verifies_and_revokes() {
        let (store, owner) = fixture().await;
        let (id, token) = mint(
            store.pool(),
            &NewGrant {
                grantor: &owner,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "ada",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[Purpose::General],
                caps: Caps {
                    tokens_per_day: Some(100),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: now_unix() + 3_600,
            },
        )
        .await
        .unwrap();
        assert!(token.starts_with("aerie-peer-"));
        let grant = verify(store.pool(), &token).await.unwrap().unwrap();
        assert_eq!(grant.id, id);
        let listed = granted(store.pool(), &owner).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, id);
        assert_eq!(grant.peer_member, "ada");
        assert_eq!(grant.models, vec!["small".to_owned()]);
        assert!(verify(store.pool(), "wrong").await.unwrap().is_none());

        revoke(store.pool(), &owner, &id).await.unwrap();
        assert!(verify(store.pool(), &token).await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_forwarded_call_is_charged_against_the_caps() {
        let (store, owner) = fixture().await;
        let (id, _token) = mint(
            store.pool(),
            &NewGrant {
                grantor: &owner,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[],
                caps: Caps {
                    tokens_per_day: Some(10),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: now_unix() + 3_600,
            },
        )
        .await
        .unwrap();
        charge(store.pool(), &id, "2026-11-17", 4, 0).await.unwrap();
        charge(store.pool(), &id, "2026-11-17", 5, 0).await.unwrap();
        let error = charge(store.pool(), &id, "2026-11-17", 2, 0)
            .await
            .unwrap_err();
        assert!(error.message().contains("daily cap"), "{error}");
        let usage = usage(store.pool(), &id, "2026-11-17").await.unwrap();
        assert_eq!(usage.tokens_today, 9);
        // A new day starts with the daily cap intact.
        charge(store.pool(), &id, "2026-11-18", 10, 0)
            .await
            .unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn an_uncapped_or_foreign_provider_grant_is_refused() {
        let (store, owner) = fixture().await;
        let error = mint(
            store.pool(),
            &NewGrant {
                grantor: &owner,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[],
                caps: Caps {
                    tokens_per_day: None,
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: now_unix() + 3_600,
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("cap"), "{error}");

        let stranger = crate::users::create(
            store.pool(),
            "ada",
            "another long password",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let error = mint(
            store.pool(),
            &NewGrant {
                grantor: &stranger.id,
                peer_hub_id: "peer-a",
                peer_fingerprint: "fp-a",
                peer_member: "",
                provider_name: "local",
                models: &["small".to_owned()],
                purposes: &[],
                caps: Caps {
                    tokens_per_day: Some(10),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: now_unix() + 3_600,
            },
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("another account"), "{error}");
        store.close().await;
    }
}
