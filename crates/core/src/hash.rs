//! SHA-256 helpers.
//!
//! Aerie uses one hash function for action hashes, artifact names, and the
//! audit chain. The hex form is lowercase.

use sha2::{Digest, Sha256};

/// Returns the SHA-256 digest of the input.
#[must_use]
pub fn sha256(input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hasher.finalize().into()
}

/// Returns the lowercase hex form of the SHA-256 digest of the input.
#[must_use]
pub fn sha256_hex(input: &[u8]) -> String {
    hex_encode(&sha256(input))
}

/// Encodes bytes as lowercase hex.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Returns the genesis value of the audit hash chain: 32 zero bytes.
///
/// The hub uses this function and the agent uses the same one, so the two
/// chains cannot drift.
#[must_use]
pub fn genesis_hash() -> String {
    hex_encode(&[0u8; 32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn genesis_is_zero() {
        assert_eq!(genesis_hash().len(), 64);
        assert!(genesis_hash().chars().all(|c| c == '0'));
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex_encode(&[0xab, 0xcd]), "abcd");
    }
}
