//! Short-lived leases for a job that only one process may run.
//!
//! The scheduler is the caller: two hubs on one store would both fire every
//! schedule. A holder renews its lease as it works, and a lease that expires
//! because the holder died is free for the next process to take over.

use aerie_core::{AerieError, Result};
use sqlx::SqlitePool;

/// Takes the lease, or reports who holds it.
///
/// A lease that has expired is taken, whatever its holder says: the holder is not
/// running any more, or it would have renewed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn acquire(
    pool: &SqlitePool,
    name: &str,
    holder: &str,
    now: i64,
    ttl: i64,
) -> Result<bool> {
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
pub async fn holder(pool: &SqlitePool, name: &str) -> Result<Option<(String, i64)>> {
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
pub async fn release(pool: &SqlitePool, name: &str, holder: &str) -> Result<()> {
    sqlx::query("DELETE FROM leases WHERE name = $1 AND holder = $2")
        .bind(name)
        .bind(holder)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    const NAME: &str = "scheduler";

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
