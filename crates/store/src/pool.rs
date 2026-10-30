//! The connection pool and the migration runner.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use sqlx::any::{AnyConnectOptions, AnyPoolOptions};
use sqlx::{AnyConnection, AnyPool};

/// The migrations that ship with this build.
pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// An open store.
#[derive(Clone, Debug)]
pub struct Store {
    pool: AnyPool,
}

/// Which database the pool is talking to.
///
/// The pragmas that matter for SQLite have no PostgreSQL equivalent, so the
/// connection hook needs to know which server it is looking at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    Sqlite,
    Postgres,
}

impl Dialect {
    fn of(url: &str) -> Self {
        if url.starts_with("postgres") {
            Self::Postgres
        } else {
            Self::Sqlite
        }
    }
}

impl Store {
    /// Opens a database file and runs the migrations.
    ///
    /// The file is created when it does not exist. A SQLite database uses WAL
    /// mode, foreign keys, and a busy timeout.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the file cannot be opened or a
    /// migration fails.
    pub async fn open(path: &Path) -> Result<Self> {
        // `AnyConnectOptions` keeps only the URL, so the SQLite driver is told
        // to create a missing file through `mode=rwc`.
        let url = format!("sqlite://{}?mode=rwc", path.display());
        Self::open_url(&url, 5).await
    }

    /// Opens an in-memory database and runs the migrations.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when a migration fails.
    pub async fn open_memory() -> Result<Self> {
        Self::open_url("sqlite::memory:", 1).await
    }

    /// Opens any database URL that a compiled-in driver understands.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the URL is malformed, when no
    /// driver matches its scheme, or when a migration fails.
    pub async fn open_url(url: &str, max_connections: u32) -> Result<Self> {
        sqlx::any::install_default_drivers();
        let dialect = Dialect::of(url);
        let options = AnyConnectOptions::from_str(url)
            .map_err(|e| AerieError::Storage(format!("bad database URL: {e}")))?;
        let pool = AnyPoolOptions::new()
            .max_connections(max_connections)
            .after_connect(move |conn, _meta| {
                Box::pin(async move {
                    if dialect == Dialect::Sqlite {
                        apply_sqlite_pragmas(conn).await?;
                    }
                    Ok(())
                })
            })
            .connect_with(options)
            .await?;
        Self::from_pool(pool).await
    }

    async fn from_pool(pool: AnyPool) -> Result<Self> {
        MIGRATIONS
            .run(&pool)
            .await
            .map_err(|e| AerieError::Storage(format!("migration failed: {e}")))?;
        Ok(Self { pool })
    }

    /// Returns the pool.
    #[must_use]
    pub fn pool(&self) -> &AnyPool {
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

/// Sets the pragmas a SQLite connection needs.
///
/// A pragma applies to the connection it runs on, so this runs for every
/// connection the pool opens, not once for the pool.
async fn apply_sqlite_pragmas(conn: &mut AnyConnection) -> std::result::Result<(), sqlx::Error> {
    let statements = [
        "PRAGMA journal_mode = WAL".to_owned(),
        "PRAGMA foreign_keys = ON".to_owned(),
        format!("PRAGMA busy_timeout = {}", BUSY_TIMEOUT.as_millis()),
    ];
    for statement in statements {
        sqlx::query(&statement).execute(&mut *conn).await?;
    }
    Ok(())
}

/// How long a SQLite connection waits for a lock.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Reads a flag column.
///
/// A flag is stored as an integer, because the values that the shared layer can
/// carry decode an `INTEGER` column as `i64` and never as a `bool`. Every reader
/// goes through this function so the two dialects cannot disagree about it.
pub(crate) fn read_flag(row: &sqlx::any::AnyRow, column: &str) -> Result<bool> {
    use sqlx::Row;
    let value: i64 = row.try_get(column)?;
    Ok(value != 0)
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
    async fn every_connection_gets_the_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pragmas.db");
        let store = Store::open(&path).await.unwrap();
        let mut conns = Vec::new();
        for _ in 0..4 {
            conns.push(store.pool().acquire().await.unwrap());
        }
        for conn in &mut conns {
            let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
                .fetch_one(&mut **conn)
                .await
                .unwrap();
            assert_eq!(journal.to_lowercase(), "wal", "WAL must be on");
            let foreign: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
                .fetch_one(&mut **conn)
                .await
                .unwrap();
            assert_eq!(foreign, 1, "foreign keys must be on");
            let timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
                .fetch_one(&mut **conn)
                .await
                .unwrap();
            assert_eq!(timeout, 5000, "the busy timeout must be set");
        }
        drop(conns);
        store.close().await;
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
