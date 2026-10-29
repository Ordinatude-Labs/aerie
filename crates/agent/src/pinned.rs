//! The approval key that this agent pinned.
//!
//! A grant is signed by the hub's Ed25519 key. The agent verifies it with the
//! public half, which it takes from the first welcome it accepts and keeps in
//! `<data-dir>/approval-key.json`. Pinning means a second hub cannot present its
//! own key to a machine that already trusts the first: the welcome is refused
//! instead, and the operator has to enrol the machine again.
//!
//! The agent holds no private key. That is the point of the design: a machine
//! can check a grant and cannot mint one, so a stolen laptop is not the fleet.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

/// The file that holds the pinned key.
pub const PIN_FILE: &str = "approval-key.json";

/// The public key and identifier that this agent trusts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PinnedKey {
    /// The identifier that a grant names.
    pub key_id: String,
    /// The public key, in hex.
    pub public_key: String,
}

impl PinnedKey {
    /// Returns the key decoded for verification.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Crypto`] when the stored value is not 32 bytes of
    /// hex, and [`AerieError::Config`] when the identifier is empty.
    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        if self.key_id.trim().is_empty() {
            return Err(AerieError::Config(
                "the pinned approval key has no identifier".to_owned(),
            ));
        }
        let bytes = aerie_core::hash::hex_decode(&self.public_key)?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| {
            AerieError::Crypto("the pinned approval key is not 32 bytes".to_owned())
        })?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| {
            AerieError::Crypto("the pinned approval key is not a curve point".to_owned())
        })?;
        // A small-order point has a signature that anyone can produce, so a pin
        // to one would accept an invented grant. `00..00` is such a point and
        // is what a build with no key used to send.
        if key.is_weak() {
            return Err(AerieError::Crypto(
                "the pinned approval key is a small-order point".to_owned(),
            ));
        }
        Ok(key)
    }
}

/// Reads the pinned key, when the file exists.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the file is readable by another user or
/// does not parse.
pub fn load(data_dir: &Path) -> Result<Option<PinnedKey>> {
    let path = data_dir.join(PIN_FILE);
    if !path.exists() {
        return Ok(None);
    }
    check_private(&path)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| AerieError::Config(format!("read the pinned key: {e}")))?;
    let key: PinnedKey = serde_json::from_str(&text)
        .map_err(|e| AerieError::Config(format!("parse the pinned key: {e}")))?;
    Ok(Some(key))
}

/// Writes the pinned key with mode `0600`.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the file cannot be written.
pub fn save(data_dir: &Path, key: &PinnedKey) -> Result<PathBuf> {
    let path = data_dir.join(PIN_FILE);
    let text = serde_json::to_string_pretty(key)
        .map_err(|e| AerieError::Config(format!("encode the pinned key: {e}")))?;
    std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Config(format!("create the data directory: {e}")))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| AerieError::Config(format!("write the pinned key: {e}")))?;
    use std::io::Write;
    file.write_all(text.as_bytes())
        .map_err(|e| AerieError::Config(format!("write the pinned key: {e}")))?;
    file.sync_all()
        .map_err(|e| AerieError::Config(format!("sync the pinned key: {e}")))?;
    Ok(path)
}

/// Pins the key from a welcome, or checks that it is the key already pinned.
///
/// The first hub to answer is trusted, which is what enrolment is. Any later
/// answer with a different key is refused: an agent that accepted a new key
/// would accept a new signature for the same machine, and the pin would mean
/// nothing.
///
/// A hub with no approval key sends two empty strings. That is not an error for
/// the session — the machine can still run R0 and R1 work — and it pins
/// nothing, so every grant is refused. The caller says so in its log.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the welcome carries half a key or a
/// key that is not a curve point, and [`AerieError::Config`] when the file
/// cannot be written.
pub fn pin_or_verify(data_dir: &Path, public_key: &str, key_id: &str) -> Result<Option<PinnedKey>> {
    if public_key.is_empty() && key_id.trim().is_empty() {
        return Ok(None);
    }
    if public_key.len() != 64 || !public_key.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AerieError::Protocol(
            "the hub sent no approval public key, so no grant could verify".to_owned(),
        ));
    }
    if key_id.trim().is_empty() {
        return Err(AerieError::Protocol(
            "the hub sent an approval key with no identifier".to_owned(),
        ));
    }
    let offered = PinnedKey {
        key_id: key_id.to_owned(),
        public_key: public_key.to_ascii_lowercase(),
    };
    // Refuse a value that is not a curve point before it is written anywhere.
    offered.verifying_key()?;
    match load(data_dir)? {
        Some(pinned) if pinned == offered => Ok(Some(pinned)),
        Some(pinned) => Err(AerieError::PolicyDenied(format!(
            "this machine pinned approval key {}, and the hub offered {}; \
             re-enrol the machine to trust a new hub",
            pinned.key_id, offered.key_id
        ))),
        None => {
            save(data_dir, &offered)?;
            Ok(Some(offered))
        }
    }
}

/// Refuses a key file that another user can read.
fn check_private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| AerieError::Config(format!("stat the pinned key: {e}")))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Config(format!(
                "{} is mode {mode:o}; it must not be readable by another user",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_pair() -> (ed25519_dalek::SigningKey, String, String) {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let key_id = aerie_store::hub_keys::identifier(&public);
        (signing, public, key_id)
    }

    #[test]
    fn the_first_welcome_pins_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let (_signing, public, key_id) = key_pair();
        let pinned = pin_or_verify(dir.path(), &public, &key_id)
            .unwrap()
            .unwrap();
        assert_eq!(pinned.key_id, key_id);
        assert_eq!(load(dir.path()).unwrap(), Some(pinned));
    }

    #[test]
    fn a_different_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (_signing, public, key_id) = key_pair();
        pin_or_verify(dir.path(), &public, &key_id).unwrap();
        let other = aerie_core::hash::hex_encode(
            ed25519_dalek::SigningKey::from_bytes(&[6u8; 32])
                .verifying_key()
                .as_bytes(),
        );
        let error = pin_or_verify(dir.path(), &other, &key_id).unwrap_err();
        assert!(error.message().contains("pinned approval key"), "{error}");
        assert_eq!(load(dir.path()).unwrap().unwrap().public_key, public);
    }

    #[test]
    fn a_welcome_without_a_key_pins_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(pin_or_verify(dir.path(), "", "").unwrap(), None);
        assert_eq!(load(dir.path()).unwrap(), None);
        // Half a key is a hub bug and is refused.
        assert!(pin_or_verify(dir.path(), "", "0123456789abcdef").is_err());
        assert!(pin_or_verify(dir.path(), "00".repeat(32).as_str(), "").is_err());
        // Sixty-four hex characters that are not a curve point are refused too.
        assert!(pin_or_verify(dir.path(), &"00".repeat(32), "0123456789abcdef").is_err());
    }
}
