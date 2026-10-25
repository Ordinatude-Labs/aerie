//! The connection pool and the migration runner.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

/// The migrations that ship with this build.
pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// An open store.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens a database file and runs the migrations.
    ///
    /// The file is created when it does not exist. The database uses WAL mode,
    /// foreign keys, and a busy timeout.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the file cannot be opened or a
    /// migration fails.
    pub async fn open(path: &Path) -> Result<Self> {
        let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
            .map_err(|e| AerieError::Storage(format!("bad database path: {e}")))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await?;
        Self::from_pool(pool).await
    }

    /// Opens an in-memory database and runs the migrations.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when a migration fails.
    pub async fn open_memory() -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(|e| AerieError::Storage(e.to_string()))?
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Self::from_pool(pool).await
    }

    async fn from_pool(pool: SqlitePool) -> Result<Self> {
        MIGRATIONS
            .run(&pool)
            .await
            .map_err(|e| AerieError::Storage(format!("migration failed: {e}")))?;
        Ok(Self { pool })
    }

    /// Returns the pool.
    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Returns the number of applied migrations.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the query fails.
    pub async fn schema_version(&self) -> Result<i64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// Closes the pool.
    pub async fn close(self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrations_run_once() {
        let store = Store::open_memory().await.unwrap();
        assert_eq!(
            store.schema_version().await.unwrap(),
            i64::try_from(MIGRATIONS.iter().count()).unwrap_or(-1),
            "every migration must be applied"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_file_store_reopens_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aerie.db");
        let store = Store::open(&path).await.unwrap();
        assert!(path.exists());
        store.close().await;
        let again = Store::open(&path).await.unwrap();
        assert_eq!(
            again.schema_version().await.unwrap(),
            i64::try_from(MIGRATIONS.iter().count()).unwrap_or(-1)
        );
        again.close().await;
    }

    #[tokio::test]
    async fn foreign_keys_are_on() {
        let store = Store::open_memory().await.unwrap();
        let enabled: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(enabled, 1);
        store.close().await;
    }
}
