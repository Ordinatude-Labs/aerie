//! An encrypted, signed copy of the database.
//!
//! `VACUUM INTO` writes a copy of a live database from one read transaction, so
//! an operator does not have to stop the hub and the copy is not torn. The copy
//! holds the schema, the owner, the audit chain, the machines, and every job,
//! with the secrets still encrypted under a master key that is not in the file.
//!
//! The copy is verified before it is encrypted: it must open, its migrations
//! must match, and its audit chain must verify. A backup that cannot be read is
//! not a backup. The plaintext copy then lives only long enough to be sealed,
//! and the sealer removes it.
//!
//! # File layout
//!
//! A backup is two files that sit beside each other:
//!
//! - `<target>.enc` holds one JSON header line, a newline, then the ciphertext;
//! - `<target>.sig` holds the Ed25519 signature of the header line, in hex.
//!
//! The header is `(version, created_at, schema_version, audit_head,
//! wrapped_key, ciphertext_sha256)`. The ciphertext is the database sealed with
//! AES-256-GCM under a random 32-byte key. The key is wrapped by the master key
//! through [`SecretStore`] and stored in the header, so the backup alone cannot
//! be opened. The ciphertext hash and the signature are checked before any
//! decryption.
//!
//! The master key is deliberately absent. A backup that carries the key and the
//! ciphertext is a backup that protects nothing, so the key backup is a separate
//! decision with a separate document.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use aerie_core::hash::{hex_encode, sha256_hex};
use aerie_core::{AerieError, Result, now_unix};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use zeroize::Zeroize;

use crate::secret_store::{SecretStore, decode_hex};

/// The suffix of the encrypted file.
pub const ENCRYPTED_SUFFIX: &str = ".enc";

/// The suffix of the signature file.
pub const SIGNATURE_SUFFIX: &str = ".sig";

/// The header version that this module writes.
pub const HEADER_VERSION: u32 = 1;

/// The setting that records the last successful backup.
const KEY: &str = "last_backup";

/// The setting that records the last successful restore drill.
const RESTORE_KEY: &str = "last_restore";

/// A backup that was written and verified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Backup {
    /// Where the encrypted copy is.
    pub path: String,
    /// Where the signature of the encrypted copy is. It is empty for a
    /// plaintext snapshot.
    pub signature: String,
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
    /// The size of the encrypted file, in bytes.
    pub bytes: u64,
}

/// The signed header of an encrypted backup.
///
/// The signature covers every field, in the order below.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    /// The header format version.
    pub version: u32,
    /// When the encrypted copy was written, in Unix seconds.
    pub created_at: i64,
    /// The schema version of the copy.
    pub schema_version: i64,
    /// The hash of the last audit row in the copy.
    pub audit_head: String,
    /// The backup key, sealed under the master key.
    pub wrapped_key: String,
    /// The SHA-256 of the ciphertext, in hex.
    pub ciphertext_sha256: String,
}

/// A backup that was restored and verified.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Restore {
    /// Where the restored database is.
    pub path: String,
    /// The schema version of the restored database.
    pub schema_version: i64,
    /// The number of audit rows that verified.
    pub audit_rows: i64,
    /// The hash of the last audit row before the drill was recorded.
    pub audit_head: String,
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
        signature: String::new(),
        schema_version,
        audit_rows: verification.count,
        audit_head: verification.head_hash,
        machines,
        jobs,
        bytes,
    })
}

/// Writes a consistent copy, verifies it, then encrypts and signs it.
///
/// The plaintext copy is removed after the encrypted file and its signature are
/// written. The target path names the plaintext copy for the time it exists;
/// the result names `<target>.enc` and `<target>.sig`.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a file already exists, when the parent
/// directory does not exist, or when the signing key file is readable by
/// another user. Returns [`AerieError::Storage`] when a file cannot be written,
/// and [`AerieError::Crypto`] when the wrap or the sealing fails.
pub async fn create(
    pool: &SqlitePool,
    master: &SecretStore,
    target: &Path,
    signing_key_file: &Path,
) -> Result<Backup> {
    let encrypted = with_suffix(target, ENCRYPTED_SUFFIX);
    let signature = with_suffix(target, SIGNATURE_SUFFIX);
    for path in [&encrypted, &signature] {
        if path.exists() {
            return Err(AerieError::Invalid(format!(
                "{} already exists; a backup never overwrites one",
                path.display()
            )));
        }
    }
    let secret_hex = read_private_key_file(signing_key_file)?;
    let signing = parse_signing_key(&secret_hex)?;

    let mut backup = snapshot(pool, target).await?;
    let mut plaintext = fs::read(target)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", target.display())))?;

    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    let wrapped_key = master.seal(&hex_encode(&key))?;
    let ciphertext = seal(&key, &plaintext)?;
    key.zeroize();
    plaintext.zeroize();

    let header = Header {
        version: HEADER_VERSION,
        created_at: now_unix(),
        schema_version: backup.schema_version,
        audit_head: backup.audit_head.clone(),
        wrapped_key,
        ciphertext_sha256: sha256_hex(&ciphertext),
    };
    let mut header_bytes = serde_json::to_vec(&header)
        .map_err(|e| AerieError::Internal(format!("write the backup header: {e}")))?;
    let signature_hex = hex_encode(&signing.sign(&header_bytes).to_bytes());
    header_bytes.push(b'\n');
    header_bytes.extend_from_slice(&ciphertext);

    let written = write_private_new(&encrypted, &header_bytes)
        .and_then(|()| write_private_new(&signature, signature_hex.as_bytes()));
    if let Err(error) = written {
        let _ = fs::remove_file(&encrypted);
        let _ = fs::remove_file(&signature);
        let _ = fs::remove_file(target);
        return Err(error);
    }
    fs::remove_file(target)
        .map_err(|e| AerieError::Storage(format!("remove {}: {e}", target.display())))?;

    record(pool, &encrypted).await?;
    backup.path = encrypted.display().to_string();
    backup.signature = signature.display().to_string();
    backup.bytes = fs::metadata(&encrypted)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", encrypted.display())))?
        .len();
    Ok(backup)
}

/// Restores an encrypted backup into a new file, verifies it, and records the drill.
///
/// The signature and the ciphertext hash are checked before the ciphertext is
/// opened. The restored copy must not exist. Its audit chain must verify, and
/// the drill is recorded in its audit log.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the target exists or the public key is
/// malformed, [`AerieError::Integrity`] when the signature, the hash, or the
/// audit chain does not verify, and [`AerieError::Crypto`] when the wrapped key
/// or the ciphertext cannot be opened.
pub async fn restore(
    master: &SecretStore,
    from: &Path,
    to: &Path,
    public_key_file: &Path,
) -> Result<Restore> {
    if to.exists() {
        return Err(AerieError::Invalid(format!(
            "{} already exists; restore never overwrites a database",
            to.display()
        )));
    }
    let public_hex = fs::read_to_string(public_key_file)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", public_key_file.display())))?;
    let public = parse_public_key(&public_hex)?;
    let (header, ciphertext) = read_encrypted(from, &public)?;

    let mut key_hex = master.open(&header.wrapped_key)?.expose().to_owned();
    let mut key: [u8; 32] = decode_hex(&key_hex)
        .ok_or_else(|| AerieError::Crypto("the wrapped key is not hex".to_owned()))?
        .try_into()
        .map_err(|_| AerieError::Crypto("the wrapped key is not 32 bytes".to_owned()))?;
    key_hex.zeroize();
    let plaintext = open(&key, &ciphertext);
    key.zeroize();
    let mut plaintext = plaintext?;
    if let Err(error) = write_private_new(to, &plaintext) {
        plaintext.zeroize();
        return Err(error);
    }
    plaintext.zeroize();

    let copy = crate::pool::Store::open(to)
        .await
        .map_err(|e| AerieError::Storage(format!("open {}: {e}", to.display())))?;
    let verification = crate::audit::verify_chain(copy.pool()).await?;
    if !verification.ok {
        copy.close().await;
        let _ = fs::remove_file(to);
        return Err(AerieError::Integrity(format!(
            "the restored copy has a broken audit chain at row {:?}",
            verification.first_bad_id
        )));
    }
    let schema_version = copy.schema_version().await?;
    crate::append_audit(
        copy.pool(),
        None,
        None,
        "backup.restored",
        &serde_json::json!({
            "source": from.display().to_string(),
            "audit_head": header.audit_head,
            "created_at": header.created_at,
        }),
    )
    .await?;
    record_kind(copy.pool(), RESTORE_KEY, &to.display().to_string()).await?;
    copy.close().await;

    Ok(Restore {
        path: to.display().to_string(),
        schema_version,
        audit_rows: verification.count,
        audit_head: verification.head_hash,
    })
}

/// Records that a restore drill succeeded on this hub, so the doctor can report it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn record_restore(pool: &SqlitePool, target: &Path) -> Result<()> {
    record_kind(pool, RESTORE_KEY, &target.display().to_string()).await
}

fn with_suffix(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Returns the signature path for an encrypted file.
fn signature_for(from: &Path) -> PathBuf {
    if from.extension().is_some_and(|ext| ext == "enc") {
        from.with_extension("sig")
    } else {
        with_suffix(from, SIGNATURE_SUFFIX)
    }
}

fn read_private_key_file(path: &Path) -> Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|e| AerieError::Storage(format!("stat {}: {e}", path.display())))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Crypto(format!(
                "{} has mode {mode:o}; a signing key must not be readable by group or other",
                path.display()
            )));
        }
    }
    fs::read_to_string(path)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", path.display())))
}

fn parse_signing_key(text: &str) -> Result<SigningKey> {
    let bytes = decode_hex(text.trim())
        .ok_or_else(|| AerieError::Invalid("the signing key is not hex".to_owned()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AerieError::Invalid("an Ed25519 secret key is 32 bytes".to_owned()))?;
    Ok(SigningKey::from_bytes(&array))
}

fn parse_public_key(text: &str) -> Result<VerifyingKey> {
    let hex: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let bytes = decode_hex(&hex)
        .ok_or_else(|| AerieError::Invalid("the public key is not hex".to_owned()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AerieError::Invalid("an Ed25519 public key is 32 bytes".to_owned()))?;
    VerifyingKey::from_bytes(&array)
        .map_err(|e| AerieError::Invalid(format!("the public key is not valid: {e}")))
}

/// Reads the encrypted file and checks its hash and signature first.
fn read_encrypted(from: &Path, public: &VerifyingKey) -> Result<(Header, Vec<u8>)> {
    let bytes =
        fs::read(from).map_err(|e| AerieError::Config(format!("read {}: {e}", from.display())))?;
    let split = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| AerieError::Integrity("the backup has no header line".to_owned()))?;
    let (header_bytes, rest) = bytes.split_at(split);
    let ciphertext = &rest[1..];
    let header: Header = serde_json::from_slice(header_bytes)
        .map_err(|e| AerieError::Integrity(format!("the backup header is not valid: {e}")))?;
    if header.version != HEADER_VERSION {
        return Err(AerieError::Integrity(format!(
            "the backup header version {} is not supported",
            header.version
        )));
    }
    if sha256_hex(ciphertext) != header.ciphertext_sha256 {
        return Err(AerieError::Integrity(
            "the ciphertext hash does not match the header".to_owned(),
        ));
    }
    let signature_path = signature_for(from);
    let signature_hex = fs::read_to_string(&signature_path)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", signature_path.display())))?;
    let signature_bytes = decode_hex(signature_hex.trim())
        .ok_or_else(|| AerieError::Invalid("the signature is not hex".to_owned()))?;
    let signature: [u8; 64] = signature_bytes
        .try_into()
        .map_err(|_| AerieError::Invalid("an Ed25519 signature is 64 bytes".to_owned()))?;
    public
        .verify_strict(header_bytes, &Signature::from_bytes(&signature))
        .map_err(|_| {
            AerieError::Integrity(
                "the backup is not signed by this key; do not restore from it".to_owned(),
            )
        })?;
    Ok((header, ciphertext.to_vec()))
}

/// Seals bytes and returns the 12-byte nonce followed by the ciphertext.
fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| AerieError::Crypto("invalid key".to_owned()))?;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| AerieError::Crypto("seal the backup failed".to_owned()))?;
    let mut out = Vec::with_capacity(12 + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() <= 12 {
        return Err(AerieError::Integrity(
            "the ciphertext is too short".to_owned(),
        ));
    }
    Aes256Gcm::new_from_slice(key)
        .map_err(|_| AerieError::Crypto("invalid key".to_owned()))?
        .decrypt(Nonce::from_slice(&sealed[..12]), &sealed[12..])
        .map_err(|_| AerieError::Crypto("open the backup failed".to_owned()))
}

fn write_private_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", path.display())))?;
    file.write_all(bytes)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

/// Records that a backup succeeded, so the doctor can report it.
async fn record(pool: &SqlitePool, target: &Path) -> Result<()> {
    record_kind(pool, KEY, &target.display().to_string()).await
}

async fn record_kind(pool: &SqlitePool, key: &str, value: &str) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
        .bind(key)
        .bind(value)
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
    read_setting(pool, KEY).await
}

/// Returns when the last restore drill succeeded, and where it wrote.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn last_restore(pool: &SqlitePool) -> Result<Option<(i64, String)>> {
    read_setting(pool, RESTORE_KEY).await
}

async fn read_setting(pool: &SqlitePool, key: &str) -> Result<Option<(i64, String)>> {
    let row = sqlx::query("SELECT value, updated_at FROM settings WHERE key = $1")
        .bind(key)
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

    fn master() -> SecretStore {
        SecretStore::new(&crate::secret_store::MasterKey::from_bytes([7u8; 32])).unwrap()
    }

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[3u8; 32])
    }

    fn key_file(dir: &std::path::Path, name: &str, hex: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, hex).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        path
    }

    fn secret_key_file(dir: &std::path::Path) -> PathBuf {
        key_file(dir, "signing.key", &hex_encode(&[3u8; 32]))
    }

    fn public_key_file(dir: &std::path::Path) -> PathBuf {
        key_file(
            dir,
            "signing.pub",
            &hex_encode(signing_key().verifying_key().as_bytes()),
        )
    }

    #[tokio::test]
    async fn an_encrypted_copy_differs_from_the_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let plain = dir.path().join("plain.db");
        snapshot(store.pool(), &plain).await.unwrap();
        let plaintext = std::fs::read(&plain).unwrap();

        let target = dir.path().join("aerie-backup.db");
        let backup = create(
            store.pool(),
            &master(),
            &target,
            &secret_key_file(dir.path()),
        )
        .await
        .unwrap();
        let encrypted = std::fs::read(&backup.path).unwrap();
        assert_ne!(encrypted, plaintext);
        assert!(!target.exists(), "the plaintext copy must be removed");
        assert!(backup.path.ends_with(".enc"));
        assert!(backup.signature.ends_with(".sig"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_bad_signature_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("aerie-backup.db");
        let backup = create(
            store.pool(),
            &master(),
            &target,
            &secret_key_file(dir.path()),
        )
        .await
        .unwrap();

        let other = SigningKey::from_bytes(&[9u8; 32]);
        let message = std::fs::read(&backup.path).unwrap();
        let header_end = message.iter().position(|byte| *byte == b'\n').unwrap();
        let forged = hex_encode(&other.sign(&message[..header_end]).to_bytes());
        std::fs::write(&backup.signature, forged).unwrap();

        let error = restore(
            &master(),
            std::path::Path::new(&backup.path),
            &dir.path().join("restored.db"),
            &public_key_file(dir.path()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "integrity");
        store.close().await;
    }

    #[tokio::test]
    async fn a_truncated_ciphertext_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("aerie-backup.db");
        let backup = create(
            store.pool(),
            &master(),
            &target,
            &secret_key_file(dir.path()),
        )
        .await
        .unwrap();

        let mut bytes = std::fs::read(&backup.path).unwrap();
        bytes.truncate(bytes.len() - 8);
        std::fs::write(&backup.path, bytes).unwrap();

        let error = restore(
            &master(),
            std::path::Path::new(&backup.path),
            &dir.path().join("restored.db"),
            &public_key_file(dir.path()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "integrity");
        store.close().await;
    }

    #[tokio::test]
    async fn a_good_backup_restores_and_its_chain_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let target = dir.path().join("aerie-backup.db");
        let backup = create(
            store.pool(),
            &master(),
            &target,
            &secret_key_file(dir.path()),
        )
        .await
        .unwrap();

        let restored_path = dir.path().join("restored.db");
        let restored = restore(
            &master(),
            std::path::Path::new(&backup.path),
            &restored_path,
            &public_key_file(dir.path()),
        )
        .await
        .unwrap();
        assert_eq!(restored.schema_version, backup.schema_version);
        assert_eq!(restored.audit_rows, backup.audit_rows);

        let copy = crate::pool::Store::open(&restored_path).await.unwrap();
        let chain = crate::audit::verify_chain(copy.pool()).await.unwrap();
        assert!(chain.ok, "the restored chain must verify");
        let action: String =
            sqlx::query_scalar("SELECT action FROM audit_events ORDER BY id DESC LIMIT 1")
                .fetch_one(copy.pool())
                .await
                .unwrap();
        assert_eq!(action, "backup.restored");
        copy.close().await;

        record_restore(store.pool(), &restored_path).await.unwrap();
        let (_, where_) = last_restore(store.pool()).await.unwrap().unwrap();
        assert_eq!(where_, restored_path.display().to_string());
        store.close().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_signing_key_that_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path()).await;
        let path = secret_key_file(dir.path());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = create(store.pool(), &master(), &dir.path().join("copy.db"), &path)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "crypto");
        store.close().await;
    }
}
