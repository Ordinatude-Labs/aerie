//! Short-lived leases for a job that only one process may run.
//!
//! The scheduler is the caller: two hubs on one store would both fire every
//! schedule. A holder renews its lease as it works, and a lease that expires
//! because the holder died is free for the next process to take over.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

/// Takes the lease, or reports who holds it.
///
/// A lease that has expired is taken, whatever its holder says: the holder is not
/// running any more, or it would have renewed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn acquire(pool: &AnyPool, name: &str, holder: &str, now: i64, ttl: i64) -> Result<bool> {
    if ttl <= 0 {
        return Err(AerieError::Invalid(
            "a lease needs a positive lifetime".to_owned(),
        ));
    }
    let result = sqlx::query(
        "INSERT INTO leases (name, holder, expires_at) VALUES ($1, $2, $3) \
         ON CONFLICT (name) DO UPDATE SET holder = excluded.holder, \
         expires_at = excluded.expires_at \
         WHERE leases.expires_at <= $4 OR leases.holder = excluded.holder",
    )
    .bind(name)
    .bind(holder)
    .bind(now + ttl)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Returns the holder and the expiry, when a lease exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn holder(pool: &AnyPool, name: &str) -> Result<Option<(String, i64)>> {
    let row: Option<(String, i64)> =
        sqlx::query_as("SELECT holder, expires_at FROM leases WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

/// Drops a lease this process holds, so another can take it at once.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn release(pool: &AnyPool, name: &str, holder: &str) -> Result<()> {
    sqlx::query("DELETE FROM leases WHERE name = $1 AND holder = $2")
        .bind(name)
        .bind(holder)
        .execute(pool)
        .await?;
    Ok(())
}

/// The name of the row that says which hub serves.
pub const HUB: &str = "hub";

/// Takes the hub lease, or reports who holds it.
///
/// A fresh table has no row, so the first hub inserts one with epoch one, and a
/// hub that follows an expired term increments the epoch of the row it replaces.
/// Two hubs racing get one row: the loser's insert conflicts, its `WHERE` fails,
/// and `RETURNING` gives it nothing. This is one statement rather than a
/// `SELECT … FOR UPDATE` because SQLite has no row lock to take and PostgreSQL
/// locks the conflicting row for the duration anyway, so one statement is the
/// portable form of the same guarantee.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn take(
    pool: &AnyPool,
    name: &str,
    holder: &str,
    now: i64,
    ttl: i64,
) -> Result<Option<i64>> {
    if ttl <= 0 {
        return Err(AerieError::Invalid(
            "a lease needs a positive lifetime".to_owned(),
        ));
    }
    let epoch: Option<i64> = sqlx::query_scalar(
        "INSERT INTO leases (name, holder, expires_at, epoch) VALUES ($1, $2, $3, 1) \
         ON CONFLICT (name) DO UPDATE SET holder = excluded.holder, \
         expires_at = excluded.expires_at, epoch = leases.epoch + 1 \
         WHERE leases.expires_at <= $4 \
         RETURNING epoch",
    )
    .bind(name)
    .bind(holder)
    .bind(now + ttl)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(epoch)
}

/// Keeps a held lease alive, and reports whether it was still held.
///
/// The `expires_at > $4` test is the whole point: a hub that was asleep past its
/// expiry does not renew a lease another hub may already have taken. A renewal
/// that changes no row means the lease is not this hub's any more.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn renew(pool: &AnyPool, name: &str, holder: &str, now: i64, ttl: i64) -> Result<bool> {
    if ttl <= 0 {
        return Err(AerieError::Invalid(
            "a lease needs a positive lifetime".to_owned(),
        ));
    }
    let result = sqlx::query(
        "UPDATE leases SET expires_at = $3 \
         WHERE name = $1 AND holder = $2 AND expires_at > $4",
    )
    .bind(name)
    .bind(holder)
    .bind(now + ttl)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Returns the holder, the epoch, and the expiry of a lease.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn current(pool: &AnyPool, name: &str) -> Result<Option<(String, i64, i64)>> {
    let row: Option<(String, i64, i64)> =
        sqlx::query_as("SELECT holder, epoch, expires_at FROM leases WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    const NAME: &str = "scheduler";

    #[tokio::test]
    async fn the_first_hub_starts_at_epoch_one() {
        let store = Store::open_memory().await.unwrap();
        assert_eq!(
            take(store.pool(), HUB, "a", 100, 15).await.unwrap(),
            Some(1)
        );
        assert_eq!(
            take(store.pool(), HUB, "b", 100, 15).await.unwrap(),
            None,
            "a live lease is not taken"
        );
        assert_eq!(
            current(store.pool(), HUB).await.unwrap(),
            Some(("a".to_owned(), 1, 115))
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_takeover_increments_the_epoch() {
        let store = Store::open_memory().await.unwrap();
        assert_eq!(
            take(store.pool(), HUB, "a", 100, 15).await.unwrap(),
            Some(1)
        );
        // One second past the expiry, the second hub takes the term.
        assert_eq!(
            take(store.pool(), HUB, "b", 116, 15).await.unwrap(),
            Some(2)
        );
        assert_eq!(
            current(store.pool(), HUB).await.unwrap(),
            Some(("b".to_owned(), 2, 131)),
            "the epoch counts the terms, so a writer can tell which one it is in"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_late_renewal_does_not_steal_a_lease_back() {
        let store = Store::open_memory().await.unwrap();
        assert_eq!(
            take(store.pool(), HUB, "a", 100, 15).await.unwrap(),
            Some(1)
        );
        assert!(renew(store.pool(), HUB, "a", 110, 15).await.unwrap());
        assert_eq!(
            current(store.pool(), HUB).await.unwrap(),
            Some(("a".to_owned(), 1, 125))
        );
        // The hub that wakes up after its own expiry is not the holder any more,
        // even before anyone else has taken the row.
        assert!(!renew(store.pool(), HUB, "b", 110, 15).await.unwrap());
        assert!(!renew(store.pool(), HUB, "a", 200, 15).await.unwrap());
        assert_eq!(
            current(store.pool(), HUB).await.unwrap(),
            Some(("a".to_owned(), 1, 125)),
            "a renewal that did not run leaves the row alone"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_released_lease_is_free_but_keeps_the_epoch() {
        let store = Store::open_memory().await.unwrap();
        assert_eq!(
            take(store.pool(), HUB, "a", 100, 15).await.unwrap(),
            Some(1)
        );
        release(store.pool(), HUB, "a").await.unwrap();
        assert!(current(store.pool(), HUB).await.unwrap().is_none());
        assert_eq!(
            take(store.pool(), HUB, "b", 101, 15).await.unwrap(),
            Some(1),
            "a released row is a fresh row, and a fresh row starts at one"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_hub_lease_holds_on_postgres() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let store = Store::open_url(&url, 5).await.unwrap();
        assert_eq!(
            take(store.pool(), HUB, "a", 100, 15).await.unwrap(),
            Some(1)
        );
        assert_eq!(take(store.pool(), HUB, "b", 100, 15).await.unwrap(), None);
        assert!(renew(store.pool(), HUB, "a", 110, 15).await.unwrap());
        assert_eq!(
            take(store.pool(), HUB, "b", 200, 15).await.unwrap(),
            Some(2)
        );
        release(store.pool(), HUB, "b").await.unwrap();
        assert!(current(store.pool(), HUB).await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn one_holder_at_a_time() {
        let store = Store::open_memory().await.unwrap();
        assert!(acquire(store.pool(), NAME, "a", 100, 30).await.unwrap());
        assert!(
            !acquire(store.pool(), NAME, "b", 100, 30).await.unwrap(),
            "a live lease is not taken"
        );
        // The holder renews without losing it.
        assert!(acquire(store.pool(), NAME, "a", 110, 30).await.unwrap());
        assert_eq!(
            holder(store.pool(), NAME).await.unwrap(),
            Some(("a".to_owned(), 140))
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_lease_is_taken_over() {
        let store = Store::open_memory().await.unwrap();
        assert!(acquire(store.pool(), NAME, "a", 100, 30).await.unwrap());
        // One second past the expiry, another process takes it.
        assert!(acquire(store.pool(), NAME, "b", 131, 30).await.unwrap());
        assert_eq!(
            holder(store.pool(), NAME).await.unwrap(),
            Some(("b".to_owned(), 161))
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_the_holder_releases() {
        let store = Store::open_memory().await.unwrap();
        assert!(acquire(store.pool(), NAME, "a", 100, 30).await.unwrap());
        release(store.pool(), NAME, "b").await.unwrap();
        assert!(holder(store.pool(), NAME).await.unwrap().is_some());
        release(store.pool(), NAME, "a").await.unwrap();
        assert!(holder(store.pool(), NAME).await.unwrap().is_none());
        assert!(acquire(store.pool(), NAME, "b", 100, 30).await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn a_lease_with_no_lifetime_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(acquire(store.pool(), NAME, "a", 100, 0).await.is_err());
        store.close().await;
    }
}
