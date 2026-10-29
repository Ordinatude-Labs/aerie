//! Verified software artefacts.
//!
//! A job that installs software names a file, and the hub needs a record that
//! the file was verified on this host. A record holds the SHA-256 of the file,
//! the detached Ed25519 signature, and the public key that verified it.
//!
//! The queue gate compares the recorded hash with the file at queue time. A
//! hash check at queue time does not stop a change between the check and the
//! run, so the agent calls [`check_all`] again immediately before it executes.
//!
//! The path is the key. Two spellings of one file are two records, because the
//! hub cannot know that a symlink and its target are the same file.

use std::path::Path;

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// The binaries that install software. A system package manager is R3.
///
/// The policy classifier returns a class and not a reason text, so the hub and
/// the agent use this list to name the installer reason.
const INSTALLERS: &[&str] = &[
    "apt", "apt-get", "dnf", "yum", "pacman", "zypper", "apk", "snap", "brew", "pkg", "dpkg",
    "rpm", "install",
];

/// The stored verification of one file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// The path as the operator gave it.
    pub path: String,
    /// The lowercase hex SHA-256 of the file at verification time.
    pub sha256: String,
    /// The Ed25519 signature over the file bytes, in hex.
    pub signature_hex: String,
    /// The Ed25519 public key, in hex.
    pub public_key_hex: String,
    /// The time of the verification, in Unix seconds.
    pub verified_at: i64,
}

/// Records or replaces the verification of one file.
///
/// A second call for the same path replaces the hash, the signature, and the
/// time, so an operator can verify a new build of one file.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the upsert fails.
pub async fn record(
    pool: &SqlitePool,
    path: &Path,
    sha256: &str,
    signature_hex: &str,
    public_key_hex: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO verified_artefacts \
             (path, sha256, signature_hex, public_key_hex, verified_at) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT(path) DO UPDATE SET \
             sha256 = excluded.sha256, \
             signature_hex = excluded.signature_hex, \
             public_key_hex = excluded.public_key_hex, \
             verified_at = excluded.verified_at",
    )
    .bind(path.to_string_lossy().as_ref())
    .bind(sha256)
    .bind(signature_hex)
    .bind(public_key_hex)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the verification record for one file, when one exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn verified(pool: &SqlitePool, path: &Path) -> Result<Option<Record>> {
    let row = sqlx::query(
        "SELECT path, sha256, signature_hex, public_key_hex, verified_at \
         FROM verified_artefacts WHERE path = $1",
    )
    .bind(path.to_string_lossy().as_ref())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Record {
        path: row.try_get("path")?,
        sha256: row.try_get("sha256")?,
        signature_hex: row.try_get("signature_hex")?,
        public_key_hex: row.try_get("public_key_hex")?,
        verified_at: row.try_get("verified_at")?,
    }))
}

/// Returns every verification record, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Record>> {
    let rows = sqlx::query(
        "SELECT path, sha256, signature_hex, public_key_hex, verified_at \
         FROM verified_artefacts ORDER BY verified_at ASC, path ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        records.push(Record {
            path: row.try_get("path")?,
            sha256: row.try_get("sha256")?,
            signature_hex: row.try_get("signature_hex")?,
            public_key_hex: row.try_get("public_key_hex")?,
            verified_at: row.try_get("verified_at")?,
        });
    }
    Ok(records)
}

/// Removes the verification record for one file.
///
/// Returns true when a row was removed, and false when the path had no record.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn forget(pool: &SqlitePool, path: &Path) -> Result<bool> {
    let result = sqlx::query("DELETE FROM verified_artefacts WHERE path = $1")
        .bind(path.to_string_lossy().as_ref())
        .execute(pool)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Returns true when the vector names a software installer.
#[must_use]
pub fn is_installer(argv: &[String]) -> bool {
    argv.first()
        .and_then(|value| Path::new(value).file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| INSTALLERS.contains(&name))
}

/// Refuses an installer vector whose file arguments are not verified.
///
/// Every argument that names a file must hold a record whose `sha256` equals
/// the hash of the file now. An installer that names no file passes, because
/// there is nothing to compare.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when a record is missing or its hash
/// differs from the file, and [`AerieError::Storage`] when the file or the
/// query fails.
pub async fn check_all(pool: &SqlitePool, argv: &[String]) -> Result<()> {
    if !is_installer(argv) {
        return Ok(());
    }
    for argument in argv {
        let path = Path::new(argument);
        if !path.is_file() {
            continue;
        }
        let now = aerie_core::hash::sha256_file_hex(path)?;
        match verified(pool, path).await? {
            None => {
                return Err(AerieError::PolicyDenied(format!(
                    "{} is named by an installer, but no verified artefact record exists; \
                     run `aerie-hub artefact verify` first",
                    path.display()
                )));
            }
            Some(record) if record.sha256 != now => {
                return Err(AerieError::PolicyDenied(format!(
                    "{} changed after it was verified: the record holds {}, and the file \
                     now hashes to {now}; run `aerie-hub artefact verify` again",
                    path.display(),
                    record.sha256
                )));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> &'static Path {
        Path::new("/srv/app/aerie.deb")
    }

    const DIGEST: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const OTHER: &str = "0f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015adba7816bf";

    #[tokio::test]
    async fn a_record_round_trips() {
        let store = crate::Store::open_memory().await.unwrap();
        record(store.pool(), path(), DIGEST, "sig", "key")
            .await
            .unwrap();
        let found = verified(store.pool(), path()).await.unwrap().unwrap();
        assert_eq!(found.path, path().to_string_lossy().into_owned());
        assert_eq!(found.sha256, DIGEST);
        assert_eq!(found.signature_hex, "sig");
        assert_eq!(found.public_key_hex, "key");
        assert!(found.verified_at >= 0);
    }

    #[tokio::test]
    async fn a_second_record_upserts() {
        let store = crate::Store::open_memory().await.unwrap();
        record(store.pool(), path(), DIGEST, "sig-one", "key-one")
            .await
            .unwrap();
        record(store.pool(), path(), OTHER, "sig-two", "key-two")
            .await
            .unwrap();
        let found = verified(store.pool(), path()).await.unwrap().unwrap();
        assert_eq!(found.sha256, OTHER);
        assert_eq!(found.signature_hex, "sig-two");
        assert_eq!(found.public_key_hex, "key-two");
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn forget_removes_the_record() {
        let store = crate::Store::open_memory().await.unwrap();
        record(store.pool(), path(), DIGEST, "sig", "key")
            .await
            .unwrap();
        assert!(forget(store.pool(), path()).await.unwrap());
        assert!(verified(store.pool(), path()).await.unwrap().is_none());
        assert!(!forget(store.pool(), path()).await.unwrap());
    }
}
