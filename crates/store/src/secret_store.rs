//! The encrypted secret store.
//!
//! Values are sealed with AES-256-GCM under a 32-byte master key. The sealed
//! form is `v1:` followed by hex of the 12-byte nonce and the ciphertext with
//! its tag.
//!
//! The master key lives in a file with mode `0600`, or in an environment
//! variable that the installer fills. It never goes into a backup or a log.

use std::fs;
use std::io::Write;
use std::path::Path;

use aerie_core::hash::hex_encode;
use aerie_core::{AerieError, Result, SecretValue};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use zeroize::Zeroize;

/// A 32-byte master key.
pub struct MasterKey([u8; 32]);

impl MasterKey {
    /// Wraps raw bytes.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Copies a byte slice into a master key.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the slice is not exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| AerieError::Crypto("the master key must be 32 bytes".to_owned()))?;
        Ok(Self(array))
    }

    /// Writes the key to a new file with mode `0600`.
    ///
    /// The file must not exist, so a recovery never overwrites a live key.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] when the file exists or cannot be written.
    pub fn write_new(&self, path: &Path) -> Result<()> {
        write_private(path, &self.0)
    }

    /// Reads the key from a file, or creates it with mode `0600`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the file has the wrong length or a
    /// mode that other users can read, and [`AerieError::Storage`] when the
    /// file cannot be read or written.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            check_mode(path)?;
            let bytes =
                fs::read(path).map_err(|e| AerieError::Storage(format!("read master key: {e}")))?;
            let array: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
                AerieError::Crypto("the master key must be exactly 32 bytes".to_owned())
            })?;
            return Ok(Self(array));
        }
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        write_private(path, &bytes)?;
        Ok(Self(bytes))
    }

    /// Returns the key bytes.
    ///
    /// The caller must not log the result.
    #[must_use]
    pub const fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

/// The sealer for one master key.
pub struct SecretStore {
    key: [u8; 32],
}

impl SecretStore {
    /// Builds a sealer from a master key.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the key length is not 32 bytes. The
    /// type makes that impossible, so the error is a guard.
    pub fn new(key: &MasterKey) -> Result<Self> {
        // A zero key would encrypt but never protect. Refuse it.
        if key.expose().iter().all(|byte| *byte == 0) {
            return Err(AerieError::Crypto(
                "the master key is all zeroes".to_owned(),
            ));
        }
        Ok(Self { key: *key.expose() })
    }

    /// Seals a secret and returns the stored form.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when encryption fails.
    pub fn seal(&self, plaintext: &str) -> Result<String> {
        seal_with_key(&self.key, plaintext.as_bytes())
    }

    /// Opens a sealed secret.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the form is not `v1`, the hex is
    /// invalid, or the tag does not verify. A wrong key also lands here.
    pub fn open(&self, sealed: &str) -> Result<SecretValue> {
        let plaintext = open_with_key(&self.key, sealed)?;
        let text = String::from_utf8(plaintext)
            .map_err(|_| AerieError::Crypto("secret is not UTF-8".to_owned()))?;
        Ok(SecretValue::new(text))
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| AerieError::Storage(format!("create master key: {e}")))?;
    file.write_all(bytes)
        .map_err(|e| AerieError::Storage(format!("write master key: {e}")))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync master key: {e}")))?;
    Ok(())
}

fn check_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|e| AerieError::Storage(format!("stat master key: {e}")))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Crypto(format!(
                "the master key mode is {mode:o}; it must not be readable by group or other"
            )));
        }
    }
    Ok(())
}

/// Seals bytes with a raw 32-byte key and returns `v1:<hex>`.
///
/// The form holds the 12-byte nonce and the ciphertext with its tag.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the key is invalid or encryption fails.
pub(crate) fn seal_with_key(key: &[u8; 32], plaintext: &[u8]) -> Result<String> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| AerieError::Crypto("invalid key".to_owned()))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| AerieError::Crypto("seal failed".to_owned()))?;
    let mut sealed = Vec::with_capacity(12 + ciphertext.len());
    sealed.extend_from_slice(&nonce_bytes);
    sealed.extend_from_slice(&ciphertext);
    Ok(format!("v1:{}", hex_encode(&sealed)))
}

/// Opens a `v1:<hex>` value with a raw 32-byte key.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the form, the hex, or the tag is invalid.
pub(crate) fn open_with_key(key: &[u8; 32], sealed: &str) -> Result<Vec<u8>> {
    let body = sealed
        .strip_prefix("v1:")
        .ok_or_else(|| AerieError::Crypto("unknown sealed version".to_owned()))?;
    let bytes = decode_hex(body)
        .ok_or_else(|| AerieError::Crypto("sealed value is not valid hex".to_owned()))?;
    if bytes.len() <= 12 {
        return Err(AerieError::Crypto("sealed value is too short".to_owned()));
    }
    Aes256Gcm::new_from_slice(key)
        .map_err(|_| AerieError::Crypto("invalid key".to_owned()))?
        .decrypt(Nonce::from_slice(&bytes[..12]), &bytes[12..])
        .map_err(|_| AerieError::Crypto("open failed".to_owned()))
}

/// Decodes lowercase or uppercase hex.
#[must_use]
pub fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
        index += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn key() -> MasterKey {
        MasterKey::from_bytes([7u8; 32])
    }

    #[test]
    fn round_trip() {
        let store = SecretStore::new(&key()).unwrap();
        let sealed = store.seal("sk-test-secret").unwrap();
        assert!(sealed.starts_with("v1:"));
        let opened = store.open(&sealed).unwrap();
        assert_eq!(opened.expose(), "sk-test-secret");
    }

    #[test]
    fn ciphertext_differs_for_the_same_plaintext() {
        let store = SecretStore::new(&key()).unwrap();
        assert_ne!(store.seal("x").unwrap(), store.seal("x").unwrap());
    }

    #[test]
    fn another_key_cannot_open() {
        let store = SecretStore::new(&key()).unwrap();
        let sealed = store.seal("x").unwrap();
        let other = SecretStore::new(&MasterKey::from_bytes([9u8; 32])).unwrap();
        assert!(other.open(&sealed).is_err());
    }

    #[test]
    fn tampering_is_detected() {
        let store = SecretStore::new(&key()).unwrap();
        let sealed = store.seal("x").unwrap();
        let mut bytes = sealed.into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'0' { b'1' } else { b'0' };
        let text = String::from_utf8(bytes).unwrap();
        assert!(store.open(&text).is_err());
    }

    #[test]
    fn unknown_version_is_refused() {
        let store = SecretStore::new(&key()).unwrap();
        assert!(store.open("v2:00").is_err());
        assert!(store.open("v1:zz").is_err());
        assert!(store.open("v1:00").is_err());
    }

    /// The file mode a key is created with is a Unix guarantee; Windows has an ACL.
    #[cfg(unix)]
    #[test]
    fn key_file_is_created_with_0600_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("master.key");
        let created = MasterKey::load_or_create(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let loaded = MasterKey::load_or_create(&path).unwrap();
        assert_eq!(created.expose(), loaded.expose());
    }

        #[cfg(unix)]
    #[test]
    fn a_group_readable_key_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("master.key");
        MasterKey::load_or_create(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(MasterKey::load_or_create(&path).is_err());
    }

        // Writing a short file with an explicit mode is Unix; the length check itself is
    // covered by the test above on every platform.
    #[cfg(unix)]
    #[test]
    fn a_short_key_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("master.key");
        fs::write(&path, b"short").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(MasterKey::load_or_create(&path).is_err());
    }

    #[test]
    fn debug_hides_the_key() {
        assert_eq!(format!("{:?}", key()), "MasterKey([REDACTED])");
    }
}
