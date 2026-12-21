//! The connection pool and the migration runner.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use sqlx::any::{AnyConnectOptions, AnyPoolOptions};
use sqlx::{AnyConnection, AnyPool};

/// The migrations that ship with this build.
pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// The same migrations in the PostgreSQL dialect.
///
/// `scripts/sqlite-to-postgres.py` generates this set from the SQLite one, and
/// the gate fails when the two disagree, so there is one source of truth for
/// the schema and a migration cannot be added to one dialect alone.
pub static MIGRATIONS_POSTGRES: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/postgres");

/// One migration at a time, per process.
///
/// SQLite has no advisory lock in `sqlx`'s migrator. Two connections that open the same fresh file at
/// the same moment both read an empty `_sqlx_migrations`, both apply migration 1, and the loser dies
/// with "table users already exists" — a half-migrated impression about a database that is fine. The
/// window makes this ordinary rather than exotic: it starts its hub on a thread that opens the store,
/// and its own first-run helpers open the same store a moment later.
///
/// The guard is process-wide and covers a **file** database only. An in-memory store is private to its
/// connection and cannot race anybody, and PostgreSQL's migrator takes its own advisory lock. Two
/// *processes* are still not serialized by this: the hub lease is what stops a second hub, and the
/// lease is taken after the store is open, so a second process can still meet the same window. That
/// is written down in `docs/operations/backup-and-restore.md` rather than hidden.
static MIGRATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Returns true when a URL is a file database that two openers could race over.
fn is_shared_file(url: &str) -> bool {
    url.starts_with("sqlite:") && !url.contains(":memory:") && !url.contains("mode=memory")
}

/// The dialect this process talks to.
///
/// A process has one database: the hub is one store and one data directory. A few
/// statements have no portable form — the audit chain takes a write lock before it
/// reads the head, and the two dialects spell that differently — so the dialect is
/// remembered here rather than threaded through every caller. The first store
/// opened in a process decides it.
static DIALECT: std::sync::OnceLock<Dialect> = std::sync::OnceLock::new();

/// Returns the dialect this process talks to.
///
/// A process that never opened a store answers `Sqlite`, which is the default
/// deployment and the one a test that forgot to open a store would be in.
#[must_use]
pub fn dialect() -> Dialect {
    *DIALECT.get().unwrap_or(&Dialect::Sqlite)
}

/// An open store.
#[derive(Clone, Debug)]
pub struct Store {
    pool: AnyPool,
    dialect: Dialect,
}

/// Which database the pool is talking to.
///
/// The pragmas that matter for SQLite have no PostgreSQL equivalent, so the
/// connection hook needs to know which server it is looking at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// A SQLite file or an in-memory database.
    Sqlite,
    /// A PostgreSQL server.
    Postgres,
}

impl Dialect {
    /// Returns the dialect's name, for a status page.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
        }
    }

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
        Self::open_url(&sqlite_url(path), 5).await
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
        // Held across the connect as well as the migration: a second opener that read the schema
        // between the first one's rows and its tables would be the same failure in a different place.
        let _one_at_a_time = if is_shared_file(url) {
            Some(MIGRATE.lock().await)
        } else {
            None
        };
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
        Self::migrate(pool, dialect).await
    }

    async fn migrate(pool: AnyPool, dialect: Dialect) -> Result<Self> {
        let _ = DIALECT.set(dialect);
        let migrator = match dialect {
            Dialect::Sqlite => &MIGRATIONS,
            Dialect::Postgres => &MIGRATIONS_POSTGRES,
        };
        migrator
            .run(&pool)
            .await
            .map_err(|e| AerieError::Storage(format!("migration failed: {e}")))?;
        Ok(Self { pool, dialect })
    }

    /// Returns the pool.
    #[must_use]
    pub fn pool(&self) -> &AnyPool {
        &self.pool
    }

    /// Returns which dialect the store is talking to.
    #[must_use]
    pub fn dialect(&self) -> Dialect {
        self.dialect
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

/// Builds the connection URL for a SQLite file.
///
/// The shared options parse the URL with `url::Url` and hand the text to the
/// SQLite driver, which strips `sqlite:` and percent-decodes the rest as a
/// filename. A Windows path cannot go in as `sqlite://C:\…` for that reason:
/// `C:` becomes a host, the drive letter is dropped, and the driver opens a
/// relative path that does not exist. The path is percent-encoded instead, so
/// it stays opaque and survives the round trip on every platform. `mode=rwc`
/// is how a missing file is created.
#[must_use]
pub fn sqlite_url(path: &Path) -> String {
    let mut url = String::from("sqlite:");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                url.push(char::from(byte));
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url.push_str("?mode=rwc");
    url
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
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *conn)
            .await?;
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

    #[test]
    fn a_windows_path_survives_the_url() {
        use sqlx::ConnectOptions;
        let path = Path::new(r"C:\Users\rmarr\aerie.db");
        let url = sqlite_url(path);
        let parsed = sqlx::any::AnyConnectOptions::from_str(&url).unwrap();
        let round_tripped = parsed.to_url_lossy();
        let decoded = sqlx::sqlite::SqliteConnectOptions::from_url(&round_tripped).unwrap();
        assert_eq!(decoded.get_filename(), path);
        let odd = Path::new("/tmp/aerie #1?.db");
        let parsed = sqlx::any::AnyConnectOptions::from_str(&sqlite_url(odd)).unwrap();
        let round_tripped = parsed.to_url_lossy();
        let decoded = sqlx::sqlite::SqliteConnectOptions::from_url(&round_tripped).unwrap();
        assert_eq!(
            decoded.get_filename(),
            odd,
            "a query and a fragment are data"
        );
    }

    #[tokio::test]
    async fn a_path_with_a_space_and_a_hash_opens() {
        let dir = tempfile::tempdir().unwrap();
        // `?` is not a legal character in a Windows file name; the round trip
        // above covers it without touching a file.
        let path = dir.path().join("aerie #1.db");
        let store = Store::open(&path).await.unwrap();
        assert!(path.exists(), "the file must be created at its own name");
        store.close().await;
    }

    /// The (table, column) pairs the server holds, in a stable order.
    async fn columns(store: &Store) -> Vec<(String, String)> {
        let sql = match store.dialect() {
            Dialect::Sqlite => {
                "SELECT m.name, p.name FROM sqlite_master m                  JOIN pragma_table_info(m.name) p                  WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' \
                 AND m.name <> '_sqlx_migrations' ORDER BY 1, 2"
            }
            Dialect::Postgres => {
                // `information_schema` holds `name`, which the shared layer
                // cannot decode, so the columns are cast to text.
                "SELECT table_name::text, column_name::text \
                 FROM information_schema.columns \
                 WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations' \
                 ORDER BY 1, 2"
            }
        };
        sqlx::query_as(sql).fetch_all(store.pool()).await.unwrap()
    }

    /// The trigger names the server holds, in a stable order.
    async fn triggers(store: &Store) -> Vec<String> {
        let sql = match store.dialect() {
            Dialect::Sqlite => "SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY 1",
            Dialect::Postgres => {
                "SELECT tgname::text FROM pg_trigger WHERE NOT tgisinternal ORDER BY 1"
            }
        };
        sqlx::query_scalar(sql)
            .fetch_all(store.pool())
            .await
            .unwrap()
    }

    /// Compares the two servers' catalogues.
    ///
    /// The servers are provisioned by `scripts/postgres-check.sh`, which creates
    /// a scratch database and drops it afterwards, so the comparison starts from
    /// an empty server. `AERIE_PG_TEST` is the URL; without it this does nothing,
    /// because a gate run cannot require a PostgreSQL server.
    #[tokio::test]
    async fn the_two_dialects_have_the_same_catalogue() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let sqlite = Store::open_memory().await.unwrap();
        let postgres = Store::open_url(&url, 5).await.unwrap();
        assert_eq!(postgres.dialect(), Dialect::Postgres);
        assert_eq!(
            postgres.schema_version().await.unwrap(),
            i64::try_from(MIGRATIONS_POSTGRES.iter().count()).unwrap_or(-1)
        );
        assert_eq!(columns(&sqlite).await, columns(&postgres).await);
        assert_eq!(triggers(&sqlite).await, triggers(&postgres).await);
        postgres.close().await;
        sqlite.close().await;
    }

    #[test]
    fn both_dialects_ship_the_same_migrations() {
        let sqlite: Vec<_> = MIGRATIONS
            .iter()
            .map(|m| (m.version, m.description.to_string()))
            .collect();
        let postgres: Vec<_> = MIGRATIONS_POSTGRES
            .iter()
            .map(|m| (m.version, m.description.to_string()))
            .collect();
        assert_eq!(
            sqlite, postgres,
            "a migration was added to one dialect alone; run scripts/sqlite-to-postgres.py"
        );
    }

    /// The account migration runs on a store that already has an owner.
    ///
    /// `0056` rebuilds the `users` table, and a rebuild is the migration shape
    /// that can lose rows. This builds a store at the version before it, puts an
    /// owner in it the way the old schema required, and then applies the rest, so
    /// an existing installation is proved to upgrade with its account intact and
    /// its single-owner trigger gone.
    #[tokio::test]
    async fn an_existing_owner_survives_the_account_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("upgrade.db");
        let url = sqlite_url(&path);
        sqlx::any::install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        let up_to_55 = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                MIGRATIONS
                    .iter()
                    .filter(|migration| migration.version < 56)
                    .cloned()
                    .collect(),
            ),
            ignore_missing: false,
            locking: true,
            no_tx: false,
            table_name: std::borrow::Cow::Borrowed("_sqlx_migrations"),
            create_schemas: std::borrow::Cow::Borrowed(&[]),
        };
        up_to_55.run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('u1', 'owner', 'x', 'owner', 0, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();

        MIGRATIONS.run(&pool).await.unwrap();

        let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(users, 1, "the rebuild keeps the account");
        let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = 'u1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(role, "owner");
        // The trigger is gone, so a second account can exist.
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('u2', 'jesse', 'x', 'member', 0, 2)",
        )
        .execute(&pool)
        .await
        .expect("a second account is allowed after the migration");
        pool.close().await;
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
