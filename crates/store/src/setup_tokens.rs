//! Tokens that let one browser form do one thing a tab is not trusted with, once.
//!
//! The admin routes are reads because a browser tab is the easiest thing in this system to leave
//! open, and the two writes that matter are the ones that hand over a value and the ones that
//! decide where a value may come from ([ADR 0016]). Adding a provider is the second kind, so the
//! tab is not trusted with it: the operator runs `aerie-hub secret setup-token` where they already
//! are, the hub prints one value, and the form must present it.
//!
//! Three things make the token smaller than the decision it stands for:
//!
//! - it names the provider **and** the kind it may create, so a token for `vault` cannot add an
//!   `age` provider;
//! - it is single use, and the use is a conditional `UPDATE` rather than a read followed by a
//!   write, so two tabs submitting at the same moment cannot both succeed;
//! - it lives [`TTL_SECS`], which is long enough to paste and short enough that a token left in a
//!   shell history is worth nothing by the time anybody finds it.
//!
//! The table holds the SHA-256 of the value and not the value ([`crate::enrolment::hash_secret`]),
//! so a copy of the database is not a set of working tokens.
//!
//! The same shape serves two decisions: adding a secret provider (ADR 0021) and the first-run
//! wizard, which is the one page a hub serves before it has an owner (ADR 0022). They differ only
//! in what the token names, so they share a table rather than growing a second copy of the same
//! mechanism with the same defects to find twice.
//!
//! [ADR 0016]: ../docs/decisions/0016-secret-provider-interface.md

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row as _};

/// How long a setup token may be used, in seconds.
pub const TTL_SECS: i64 = 300;

/// What one token may do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    /// Add one secret provider, named by the token.
    Provider,
    /// Complete the first run: the owner account and the installation's model provider.
    FirstRun,
}

impl Purpose {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::FirstRun => "first-run",
        }
    }

    /// Reads one, or `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "provider" => Some(Self::Provider),
            "first-run" => Some(Self::FirstRun),
            _ => None,
        }
    }
}

/// One issued token, as a listing shows it. The value and its hash are not here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Issued {
    /// What it may do.
    pub purpose: Purpose,
    /// The provider it names, or empty for the first run.
    pub subject: String,
    /// The kind it may create, or empty for the first run.
    pub kind: String,
    /// When it was issued, in unix time.
    pub issued_at: i64,
    /// When it stops working, in unix time.
    pub expires_at: i64,
    /// When it was spent, in unix time.
    pub used_at: Option<i64>,
}

/// Records an issued token.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the provider, the kind, or the hash is empty, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn issue(
    pool: &AnyPool,
    purpose: Purpose,
    subject: &str,
    kind: &str,
    token_hash: &str,
    issued_by: &str,
    now: i64,
) -> Result<()> {
    // A provider token names what it may create, because a token for "some provider" would let a
    // mistyped form write under a name that already exists. A first-run token names nothing,
    // because the hub it belongs to has nothing yet, and the route refuses once an owner exists.
    if purpose == Purpose::Provider && (subject.trim().is_empty() || kind.trim().is_empty()) {
        return Err(AerieError::Invalid(
            "a setup token names the provider and the kind it may create".to_owned(),
        ));
    }
    if token_hash.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a setup token is stored as its hash, and the hash is empty".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO setup_tokens \
         (id, purpose, subject, kind, token_hash, issued_at, issued_by, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(purpose.as_str())
    .bind(subject.trim())
    .bind(kind.trim())
    .bind(token_hash)
    .bind(now)
    .bind(issued_by)
    .bind(now.saturating_add(TTL_SECS))
    .execute(pool)
    .await?;
    Ok(())
}

/// Spends a token, and says whether it was spent.
///
/// The condition is the whole of the guarantee: right hash, right provider, right kind, not
/// expired, not already used. The `UPDATE` is what makes it single use — a read followed by a
/// write would let two requests both see an unspent token.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails. A token that does not match is `false`
/// and not an error: a caller learns that the token is not usable, not which part was wrong.
pub async fn consume(
    pool: &AnyPool,
    token_hash: &str,
    purpose: Purpose,
    subject: &str,
    kind: &str,
    now: i64,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE setup_tokens SET used_at = $6 \
         WHERE token_hash = $1 AND purpose = $2 AND subject = $3 AND kind = $4 \
           AND used_at IS NULL AND expires_at > $5",
    )
    .bind(token_hash)
    .bind(purpose.as_str())
    .bind(subject.trim())
    .bind(kind.trim())
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}

/// Returns the tokens that could still be spent at `now`, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn live(pool: &AnyPool, now: i64) -> Result<Vec<Issued>> {
    let rows = sqlx::query(
        "SELECT purpose, subject, kind, issued_at, expires_at, used_at FROM setup_tokens \
         WHERE used_at IS NULL AND expires_at > $1 ORDER BY issued_at DESC",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let purpose: String = row.try_get("purpose")?;
            Ok(Issued {
                purpose: Purpose::parse(&purpose).unwrap_or(Purpose::Provider),
                subject: row.try_get("subject")?,
                kind: row.try_get("kind")?,
                issued_at: row.try_get("issued_at")?,
                expires_at: row.try_get("expires_at")?,
                used_at: row.try_get("used_at")?,
            })
        })
        .collect()
}

/// Deletes the tokens that expired before `now`, and returns how many went.
///
/// A used token is history and goes with the expired ones: nothing reads it, and a table of
/// hashes is not worth keeping.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn prune(pool: &AnyPool, now: i64) -> Result<u64> {
    let gone = sqlx::query("DELETE FROM setup_tokens WHERE expires_at <= $1")
        .bind(now)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_token_is_spent_once_and_only_for_what_it_names() {
        let store = store().await;
        let hash = crate::enrolment::hash_secret("token-one");
        issue(
            store.pool(),
            Purpose::Provider,
            "vault",
            "vault",
            &hash,
            "owner",
            1_000,
        )
        .await
        .unwrap();
        // Another provider, and another kind, are both refusals and spend nothing.
        assert!(
            !consume(
                store.pool(),
                &hash,
                Purpose::Provider,
                "other",
                "vault",
                1_001
            )
            .await
            .unwrap()
        );
        assert!(
            !consume(
                store.pool(),
                &hash,
                Purpose::Provider,
                "vault",
                "age",
                1_001
            )
            .await
            .unwrap()
        );
        assert!(
            consume(
                store.pool(),
                &hash,
                Purpose::Provider,
                "vault",
                "vault",
                1_001
            )
            .await
            .unwrap()
        );
        assert!(
            !consume(
                store.pool(),
                &hash,
                Purpose::Provider,
                "vault",
                "vault",
                1_002
            )
            .await
            .unwrap(),
            "a spent token is spent"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_token_stops_working_when_it_expires() {
        let store = store().await;
        let hash = crate::enrolment::hash_secret("token-two");
        issue(
            store.pool(),
            Purpose::Provider,
            "vault",
            "vault",
            &hash,
            "owner",
            1_000,
        )
        .await
        .unwrap();
        let at = 1_000 + TTL_SECS;
        assert!(
            !consume(store.pool(), &hash, Purpose::Provider, "vault", "vault", at)
                .await
                .unwrap(),
            "the token ends at its expiry, not after it"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_table_holds_a_hash_and_not_the_token() {
        let store = store().await;
        let token = "a-value-nobody-should-read-back";
        issue(
            store.pool(),
            Purpose::Provider,
            "vault",
            "vault",
            &crate::enrolment::hash_secret(token),
            "owner",
            1_000,
        )
        .await
        .unwrap();
        let stored: String = sqlx::query_scalar("SELECT token_hash FROM setup_tokens")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_ne!(stored, token);
        assert_eq!(stored, crate::enrolment::hash_secret(token));
        store.close().await;
    }

    #[tokio::test]
    async fn a_listing_holds_the_tokens_that_can_still_be_spent() {
        let store = store().await;
        issue(
            store.pool(),
            Purpose::Provider,
            "vault",
            "vault",
            &crate::enrolment::hash_secret("a"),
            "owner",
            1_000,
        )
        .await
        .unwrap();
        let live_now = live(store.pool(), 1_010).await.unwrap();
        assert_eq!(live_now.len(), 1);
        assert_eq!(live_now[0].subject, "vault");
        assert_eq!(live_now[0].purpose, Purpose::Provider);
        assert!(live_now[0].used_at.is_none());
        assert!(
            live(store.pool(), 1_000 + TTL_SECS)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn pruning_removes_the_tokens_that_expired() {
        let store = store().await;
        issue(
            store.pool(),
            Purpose::Provider,
            "vault",
            "vault",
            &crate::enrolment::hash_secret("a"),
            "owner",
            1_000,
        )
        .await
        .unwrap();
        assert_eq!(prune(store.pool(), 1_010).await.unwrap(), 0);
        assert_eq!(prune(store.pool(), 1_000 + TTL_SECS).await.unwrap(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_provider_or_hash_is_refused_before_a_row_is_written() {
        let store = store().await;
        assert!(
            issue(
                store.pool(),
                Purpose::Provider,
                "",
                "vault",
                "ab",
                "owner",
                1_000
            )
            .await
            .is_err()
        );
        assert!(
            issue(
                store.pool(),
                Purpose::Provider,
                "vault",
                "vault",
                "",
                "owner",
                1_000
            )
            .await
            .is_err()
        );
        store.close().await;
    }
}
