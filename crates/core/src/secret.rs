//! A wrapper that keeps a secret out of logs.
//!
//! A `SecretValue` zeroes its buffer on drop and prints a placeholder in
//! `Debug`. It never implements `Serialize` and never implements `Display`, so
//! a secret cannot reach a log line, an API response, or a JSON file by
//! accident. A caller that needs the bytes calls [`SecretValue::expose`] at the
//! one place that writes them, for example the child process pipe.

use std::fmt;

use zeroize::{Zeroize, Zeroizing};

/// A secret string.
pub struct SecretValue {
    inner: Zeroizing<String>,
}

impl SecretValue {
    /// Wraps a secret string.
    ///
    /// The input is moved into zeroizing storage. A caller should not keep a
    /// copy.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self {
            inner: Zeroizing::new(value),
        }
    }

    /// Returns the secret bytes.
    ///
    /// Use this only at the sink that needs the value. Do not store the result.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.inner.as_str()
    }

    /// Returns the number of bytes in the secret.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns true when the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([REDACTED])")
    }
}

impl Drop for SecretValue {
    fn drop(&mut self) {
        self.inner.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value() {
        let secret = SecretValue::new("hunter2".to_owned());
        assert_eq!(format!("{secret:?}"), "SecretValue([REDACTED])");
        assert!(!format!("{secret:?}").contains("hunter2"));
    }

    #[test]
    fn expose_returns_the_value() {
        let secret = SecretValue::new("abc".to_owned());
        assert_eq!(secret.expose(), "abc");
        assert_eq!(secret.len(), 3);
        assert!(!secret.is_empty());
    }

    #[test]
    fn empty_secret_is_allowed_but_reported() {
        let secret = SecretValue::new(String::new());
        assert!(secret.is_empty());
    }
}
