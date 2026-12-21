//! Password hashing with Argon2id.
//!
//! Hashing is CPU-bound. Do not call it on an async worker thread. The hub
//! calls it from `tokio::task::spawn_blocking`.

use aerie_core::{AerieError, Result};
use argon2::Argon2;
use argon2::password_hash::{
    PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng,
};

/// The stored hash for an account that has no password.
///
/// It is deliberately not an Argon2 hash, so [`verify_password`] can never accept any password
/// against it. The desktop first run holds its key in the platform key store and creates the owner
/// without a password; the CLI paths still create accounts with a real hash.
pub const PASSWORDLESS_HASH: &str = "!passwordless";

/// Hashes a password with Argon2id and a random salt.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the hash cannot be computed.
pub fn hash_password(password: &str) -> Result<String> {
    if password.chars().count() < 12 {
        return Err(AerieError::Invalid(
            "the password must hold at least 12 characters".to_owned(),
        ));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| AerieError::Crypto(format!("password hash failed: {e}")))
}

/// Checks a password against a stored hash.
///
/// Returns `false` on a parse error, so a broken row cannot authenticate.
#[must_use]
pub fn verify_password(stored_hash: &str, password: &str) -> bool {
    if stored_hash == PASSWORDLESS_HASH {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password(&hash, "correct horse battery"));
        assert!(!verify_password(&hash, "wrong horse battery"));
    }

    #[test]
    fn the_same_password_gets_a_new_salt() {
        let a = hash_password("correct horse battery").unwrap();
        let b = hash_password("correct horse battery").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn a_short_password_is_refused() {
        assert!(hash_password("short").is_err());
    }

    #[test]
    fn a_broken_hash_never_authenticates() {
        assert!(!verify_password("not-a-hash", "anything"));
        assert!(!verify_password(PASSWORDLESS_HASH, ""));
        assert!(!verify_password(PASSWORDLESS_HASH, "anything"));
    }
}
