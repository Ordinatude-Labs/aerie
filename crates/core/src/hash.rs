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

/// Returns the lowercase hex form of the SHA-256 digest of a whole file.
///
/// The file is read in blocks, so a large installer does not need its size in
/// memory to be verified.
///
/// # Errors
///
/// Returns [`crate::AerieError::Storage`] when the file cannot be read.
pub fn sha256_file_hex(path: &std::path::Path) -> crate::Result<String> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)
        .map_err(|e| crate::AerieError::Storage(format!("open {}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut block)
            .map_err(|e| crate::AerieError::Storage(format!("read {}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    Ok(hex_encode(&hasher.finalize()))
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

/// Decodes a hex string, in either case.
///
/// # Errors
///
/// Returns [`crate::AerieError::Invalid`] on an odd length or a character that
/// is not hex.
pub fn hex_decode(text: &str) -> crate::Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return Err(crate::AerieError::Invalid(
            "the hex string has an odd length".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().as_chunks::<2>().0 {
        let high = hex_value(pair[0]).ok_or_else(|| {
            crate::AerieError::Invalid("the hex string holds a non-hex character".to_owned())
        })?;
        let low = hex_value(pair[1]).ok_or_else(|| {
            crate::AerieError::Invalid("the hex string holds a non-hex character".to_owned())
        })?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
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

    #[test]
    fn hex_decodes_what_it_encodes() {
        let bytes = [0x00, 0x0f, 0xa5, 0xff];
        assert_eq!(hex_decode(&hex_encode(&bytes)).unwrap(), bytes);
        assert_eq!(hex_decode("ABCD").unwrap(), vec![0xab, 0xcd]);
    }

    #[test]
    fn a_bad_hex_string_is_refused() {
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }
}
