//! A detached signature over a checksum file.
//!
//! A hash proves that a download is not corrupt. It does not prove where the
//! file came from, because whoever served the file could serve a different
//! checksum with it. The signature is what ties the checksum file to a key that
//! the operator trusts, and the key is the only thing that must arrive by a
//! channel the operator already trusts.
//!
//! The format is deliberately small: the signature is Ed25519 over the exact
//! bytes of the checksum file, written as lowercase hex, and the public key is
//! the 32-byte key in lowercase hex. There is no header to parse and no version
//! to negotiate, so there is nothing to get wrong on the way in.
//!
//! This is not minisign and not cosign. A release that signs with either of them
//! needs the tool that reads it; this module reads the Aerie release signature,
//! and the doc says so instead of implying compatibility.

use std::path::Path;

use aerie_core::{AerieError, Result, hash::hex_decode, hash::hex_encode};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// The default name of a signature file, next to `SHA256SUMS`.
pub const SIGNATURE_FILE: &str = "SHA256SUMS.sig";

/// Parses a public key from hex, ignoring whitespace and `#` comments.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not 32 bytes of hex.
pub fn parse_key(text: &str) -> Result<VerifyingKey> {
    let hex: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let bytes = hex_decode(&hex)
        .map_err(|e| AerieError::Invalid(format!("the public key is not hex: {e}")))?;
    let array: [u8; 32] = bytes.try_into().map_err(|_| {
        AerieError::Invalid(format!(
            "an Ed25519 public key is 32 bytes, and this one is {}",
            hex.len() / 2
        ))
    })?;
    VerifyingKey::from_bytes(&array)
        .map_err(|e| AerieError::Invalid(format!("the public key is not valid: {e}")))
}

/// Parses a signature from hex.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not 64 bytes of hex.
pub fn parse_signature(text: &str) -> Result<Signature> {
    let hex: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let bytes = hex_decode(&hex)
        .map_err(|e| AerieError::Invalid(format!("the signature is not hex: {e}")))?;
    let array: [u8; 64] = bytes.try_into().map_err(|_| {
        AerieError::Invalid(format!(
            "an Ed25519 signature is 64 bytes, and this one is {}",
            hex.len() / 2
        ))
    })?;
    Ok(Signature::from_bytes(&array))
}

/// A key pair, in hex.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyPair {
    /// The secret key, 32 bytes of hex. It never leaves the release host.
    pub secret: String,
    /// The public key, 32 bytes of hex. It ships with the release.
    pub public: String,
}

/// Returns a new key pair, from the operating system's random source.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the key cannot be formed.
pub fn keygen() -> Result<KeyPair> {
    use rand::RngCore;
    let mut seed = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut seed);
    let key = SigningKey::from_bytes(&seed);
    Ok(KeyPair {
        secret: hex_encode(&seed),
        public: hex_encode(key.verifying_key().as_bytes()),
    })
}

/// Signs the exact bytes of a file.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the secret key is not 32 bytes of hex.
pub fn sign_bytes(message: &[u8], secret_hex: &str) -> Result<String> {
    let bytes = hex_decode(secret_hex.trim())
        .map_err(|e| AerieError::Invalid(format!("the secret key is not hex: {e}")))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AerieError::Invalid("an Ed25519 secret key is 32 bytes".to_owned()))?;
    let key = SigningKey::from_bytes(&array);
    Ok(hex_encode(&key.sign(message).to_bytes()))
}

/// Verifies a detached signature over a message.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when the signature does not match, so a
/// caller can tell a wrong file from a wrong path.
pub fn verify_detached(message: &[u8], signature_hex: &str, key_hex: &str) -> Result<()> {
    let key = parse_key(key_hex)?;
    let signature = parse_signature(signature_hex)?;
    key.verify_strict(message, &signature).map_err(|_| {
        AerieError::Integrity(
            "the checksum file is not signed by this key; do not install from it".to_owned(),
        )
    })
}

/// Verifies a signature file over a checksum file.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when either file cannot be read,
/// [`AerieError::Invalid`] for a malformed key or signature, and
/// [`AerieError::Integrity`] when they do not match.
pub fn verify_file(sums: &Path, signature: &Path, key: &str) -> Result<()> {
    let message = std::fs::read(sums)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", sums.display())))?;
    let signature_text = std::fs::read_to_string(signature)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", signature.display())))?;
    verify_detached(&message, &signature_text, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const SUMS: &str =
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  aerie.deb\n";

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn key_hex() -> String {
        aerie_core::hash::hex_encode(key().verifying_key().as_bytes())
    }

    fn signature_hex(message: &[u8]) -> String {
        aerie_core::hash::hex_encode(&key().sign(message).to_bytes())
    }

    #[test]
    fn a_correct_signature_verifies() {
        let signature = signature_hex(SUMS.as_bytes());
        verify_detached(SUMS.as_bytes(), &signature, &key_hex()).unwrap();
    }

    #[test]
    fn a_changed_message_is_refused() {
        let signature = signature_hex(SUMS.as_bytes());
        let tampered = SUMS.replace("ba7816", "ba7817");
        let error = verify_detached(tampered.as_bytes(), &signature, &key_hex()).unwrap_err();
        assert_eq!(error.code(), "integrity");
    }

    #[test]
    fn another_key_is_refused() {
        let signature = signature_hex(SUMS.as_bytes());
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let other_hex = aerie_core::hash::hex_encode(other.verifying_key().as_bytes());
        let error = verify_detached(SUMS.as_bytes(), &signature, &other_hex).unwrap_err();
        assert_eq!(error.code(), "integrity");
    }

    #[test]
    fn a_key_with_comments_and_line_breaks_parses() {
        let broken = format!("# aerie release key\n{}\n", key_hex());
        let parsed = parse_key(&broken).unwrap();
        assert_eq!(parsed.as_bytes(), key().verifying_key().as_bytes());
    }

    #[test]
    fn a_short_key_is_refused() {
        assert!(parse_key("aabb").is_err());
        assert!(parse_signature("aabb").is_err());
        assert!(parse_key("zz").is_err());
    }

    #[test]
    fn a_signature_file_is_checked_against_a_checksum_file() {
        let dir = tempfile::tempdir().unwrap();
        let sums = dir.path().join("SHA256SUMS");
        let sig = dir.path().join(SIGNATURE_FILE);
        std::fs::write(&sums, SUMS).unwrap();
        std::fs::write(&sig, signature_hex(SUMS.as_bytes())).unwrap();
        verify_file(&sums, &sig, &key_hex()).unwrap();

        std::fs::write(&sums, SUMS.replace("aerie.deb", "evil.deb")).unwrap();
        let error = verify_file(&sums, &sig, &key_hex()).unwrap_err();
        assert_eq!(error.code(), "integrity");
    }

    #[test]
    fn a_generated_key_signs_what_it_verifies() {
        let pair = keygen().unwrap();
        let signature = sign_bytes(SUMS.as_bytes(), &pair.secret).unwrap();
        verify_detached(SUMS.as_bytes(), &signature, &pair.public).unwrap();
        assert_ne!(pair.secret, pair.public);
        assert_eq!(pair.secret.len(), 64);
    }

    #[test]
    fn a_malformed_secret_key_is_refused() {
        assert!(sign_bytes(b"x", "not hex").is_err());
        assert!(sign_bytes(b"x", "aabb").is_err());
    }

    #[test]
    fn a_missing_signature_file_is_a_config_error() {
        let dir = tempfile::tempdir().unwrap();
        let sums = dir.path().join("SHA256SUMS");
        std::fs::write(&sums, SUMS).unwrap();
        let error = verify_file(&sums, &dir.path().join("nope.sig"), &key_hex()).unwrap_err();
        assert_eq!(error.code(), "config");
    }
}
