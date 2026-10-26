//! The binary integrity hash.
//!
//! The agent sends the SHA-256 hash of its own executable in every heartbeat.
//! The hub records the first value it sees and quarantines the machine when a
//! later value differs. The hash is computed once per process, because the
//! binary does not change while it runs.

use std::sync::OnceLock;

use aerie_core::AerieError;
use aerie_core::Result;
use aerie_core::hash::sha256_file_hex;

static SELF_HASH: OnceLock<String> = OnceLock::new();

/// Returns the lowercase SHA-256 hex hash of the running executable.
///
/// The value is computed on the first call and reused after that.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the executable path cannot be found or
/// the file cannot be read.
pub fn self_hash() -> Result<String> {
    if let Some(hash) = SELF_HASH.get() {
        return Ok(hash.clone());
    }
    let path = std::env::current_exe()
        .map_err(|e| AerieError::Storage(format!("locate the agent binary: {e}")))?;
    let hash = sha256_file_hex(&path)?;
    Ok(SELF_HASH.get_or_init(|| hash).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_self_hash_is_lowercase_hex_and_stable() {
        let first = self_hash().unwrap();
        let second = self_hash().unwrap();
        assert_eq!(first.len(), 64);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
        assert_eq!(first, second);
    }
}
