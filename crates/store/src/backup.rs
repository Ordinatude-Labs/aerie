//! A consistent copy of the database.
//!
//! `VACUUM INTO` writes a copy of a live database from one read transaction, so
//! an operator does not have to stop the hub and the copy is not torn. The copy
//! holds the schema, the owner, the audit chain, the machines, and every job,
//! with the secrets still encrypted under a master key that is not in the file.
//!
//! The master key is deliberately absent. A backup that carries the key and the
//! ciphertext is a backup that protects nothing, so the key backup is a separate
//! decision with a separate document.
//!
//! The copy is verified before the caller hears about it: it must open, its
//! migrations must match, and its audit chain must verify. A backup that cannot
//! be read is not a backup.

use std::path::Path;

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// The setting that records the last successful backup.
const KEY: &str = "last_backup";

/// A backup that was written and verified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Backup {
    /// Where the copy is.
    pub path: String,
    /// The schema version of the copy.
    pub schema_version: i64,
    /// The number of audit rows that verified.
    pub audit_rows: i64,
    /// The hash of the last audit row.
    pub audit_head: String,
    /// The number of machines.
    pub machines: i64,
    /// The number of jobs.
    pub jobs: i64,
    /// The size of the file, in bytes.
    pub bytes: u64,
}

/// Writes a consistent copy and verifies it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the target exists or the parent
/// directory does not, and [`AerieError::Storage`] when the copy or the
/// verification fails.
pub async fn snapshot(pool: &SqlitePool, target: &Path) -> Result<Backup> {
    if target.exists() {
        return Err(AerieError::Invalid(format!(
            "{} already exists; a backup never overwrites one",
            target.display()
        )));
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(AerieError::Invalid(format!(
            "{} is not a directory",
            parent.display()
        )));
    }
    // The path goes into the statement, so quote it by escaping the quote
    // character rather than by binding: SQLite does not bind a file name here.
    let quoted = target.display().to_string().replace('\'', "''");
    sqlx::query(&format!("VACUUM INTO '{quoted}'"))
        .execute(pool)
        .await
        .map_err(|e| AerieError::Storage(format!("write the copy: {e}")))?;

    if !target.exists() {
        return Err(AerieError::Storage(format!(
            "the copy at {} was not written; SQLite does not copy an in-memory database here",
            target.display()
        )));
    }
    // A backup carries the machine names, the job argument vectors, and the
    // encrypted secrets. It is for the service user only, like the database.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            AerieError::Storage(format!("set the mode of {}: {e}", target.display()))
        })?;
    }
    let copy = crate::pool::Store::open(target)
        .await
        .map_err(|e| AerieError::Storage(format!("open the copy: {e}")))?;
    let schema_version = copy.schema_version().await?;
    let verification = crate::audit::verify_chain(copy.pool()).await?;
    if !verification.ok {
        return Err(AerieError::Integrity(format!(
            "the copy has a broken audit chain at row {:?}",
            verification.first_bad_id
        )));
    }
    let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
        .fetch_one(copy.pool())
        .await?;
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(copy.pool())
        .await?;
    copy.close().await;

    let bytes = std::fs::metadata(target)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", target.display())))?
        .len();
    record(pool, target).await?;

    Ok(Backup {
        path: target.display().to_string(),
        schema_version,
        audit_rows: verification.count,
        audit_head: verification.head_hash,
        machines,
        jobs,
        bytes,
    })
}

/// Records that a backup succeeded, so the doctor can report it.
async fn record(pool: &SqlitePool, target: &Path) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
        .bind(KEY)
        .bind(target.display().to_string())
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns when the last backup succeeded, and where it went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn last(pool: &SqlitePool) -> Result<Option<(i64, String)>> {
    let row = sqlx::query("SELECT value, updated_at FROM settings WHERE key = ?")
        .bind(KEY)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let value: String = row.try_get("value")?;
    if value.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some((row.try_get("updated_at")?, value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store(dir: &std::path::Path) -> crate::pool::Store {
        let store = crate::pool::Store::open(&dir.join("live.db"))
            .await
            .unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        crate::append_audit(
            store.pool(),
            None,
            None,
            "test.event",
            &serde_json::json!({"note": "the chain needs one row"}),
        )
        .await
        .unwrap();
        store
    }

    #[tokio::test]
    async fn a_copy_opens_and_its_chain_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("aerie-backup.db");
        let backup = snapshot(store.pool(), &target).await.unwrap();
        assert_eq!(backup.audit_rows, 1);
        assert_eq!(backup.jobs, 0);
        assert!(backup.bytes > 0);
        assert!(target.is_file());
        let copy = crate::pool::Store::open(&target).await.unwrap();
        assert_eq!(copy.schema_version().await.unwrap(), backup.schema_version);
        assert!(crate::audit::verify_chain(copy.pool()).await.unwrap().ok);
        copy.close().await;
        store.close().await;
    }

    #[tokio::test]
    async fn an_in_memory_database_refuses_rather_than_writing_nothing() {
        let store = crate::pool::Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let error = snapshot(store.pool(), &dir.path().join("copy.db"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "storage");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_is_private_to_the_service_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("copy.db");
        snapshot(store.pool(), &target).await.unwrap();
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        store.close().await;
    }

    #[tokio::test]
    async fn a_copy_never_overwrites_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("aerie-backup.db");
        std::fs::write(&target, b"not a database").unwrap();
        let error = snapshot(store.pool(), &target).await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn a_copy_needs_a_directory_that_exists() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let error = snapshot(store.pool(), Path::new("/nonexistent/dir/aerie.db"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn a_backup_is_recorded_for_the_doctor() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        assert!(last(store.pool()).await.unwrap().is_none());
        let target = dir.path().join("aerie-backup.db");
        snapshot(store.pool(), &target).await.unwrap();
        let (when, where_) = last(store.pool()).await.unwrap().unwrap();
        assert!(when > 0);
        assert!(where_.ends_with("aerie-backup.db"));
        store.close().await;
    }
}
