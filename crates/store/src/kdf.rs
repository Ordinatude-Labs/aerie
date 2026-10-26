//! HKDF-SHA256 without a failure path.
//!
//! The store derives several signing keys from the master key. Each derivation
//! needs the same two steps: extract a pseudorandom key from the master key and
//! a salt, then expand it into 32 bytes with a label. The `hkdf` crate returns
//! `Err` from the expand step, and callers have no sensible answer for that
//! error: a signing key cannot be "unknown". Returning a zero key would turn an
//! impossible error into a forgeable signature, so this module writes the one
//! case the store needs and has no failure path at all.
//!
//! [`expand_sha256_32`] output is byte-identical to `hkdf`'s
//! `Hkdf::<Sha256>::expand` for a 32-byte output, which the test proves. A key
//! derived before this module existed stays valid.

use aerie_policy::hmac::hmac_sha256;

/// The length of every derived signing key, in bytes.
pub const KEY_LEN: usize = 32;

/// The single block counter byte that HKDF-Expand appends for the first block.
const BLOCK_ONE: u8 = 1;

/// Derives 32 bytes from `ikm` with `salt` and `info`.
///
/// This is RFC 5869 extract-then-expand with SHA-256 and an output length of
/// 32 bytes, which is one block. The first block is
/// `HMAC(PRK, info || 0x01)`, so the expansion is one HMAC call and cannot
/// fail.
#[must_use]
pub fn expand_sha256_32(salt: &[u8], info: &[u8], ikm: &[u8]) -> [u8; KEY_LEN] {
    let prk = hmac_sha256(salt, ikm);
    let mut message = Vec::with_capacity(info.len() + 1);
    message.extend_from_slice(info);
    message.push(BLOCK_ONE);
    hmac_sha256(&prk, &message)
}

#[cfg(test)]
mod tests {
    use hkdf::Hkdf;
    use sha2::Sha256;

    use super::*;

    /// Returns the key from the reference implementation.
    fn reference(salt: &[u8], info: &[u8], ikm: &[u8]) -> [u8; KEY_LEN] {
        let hkdf = Hkdf::<Sha256>::new(Some(salt), ikm);
        let mut key = [0u8; KEY_LEN];
        hkdf.expand(info, &mut key).unwrap();
        key
    }

    #[test]
    fn the_output_matches_the_reference_implementation() {
        let cases: [(&[u8], &[u8], &[u8]); 3] = [
            (
                b"aerie approval signature",
                b"approval-grant-hmac-v1",
                &[7u8; 32],
            ),
            (
                b"aerie criteria signature",
                b"criteria-set-hmac-v1",
                &[9u8; 32],
            ),
            (b"", b"", b"short"),
        ];
        for (salt, info, ikm) in cases {
            assert_eq!(
                expand_sha256_32(salt, info, ikm),
                reference(salt, info, ikm),
                "salt {salt:?} info {info:?}"
            );
        }
    }

    #[test]
    fn a_different_label_gives_a_different_key() {
        let key = [3u8; 32];
        assert_ne!(
            expand_sha256_32(b"aerie", b"one", &key),
            expand_sha256_32(b"aerie", b"two", &key)
        );
    }
}
