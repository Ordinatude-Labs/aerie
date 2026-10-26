//! The error type shared by every Aerie crate.

use thiserror::Error;

/// Result alias used across Aerie.
pub type Result<T> = std::result::Result<T, AerieError>;

/// An error that a caller can act on.
///
/// Each variant names the layer that failed. A failure is closed: the caller
/// never continues on an error.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AerieError {
    /// A configuration value is missing or invalid.
    #[error("configuration error: {0}")]
    Config(String),

    /// A storage operation failed.
    #[error("storage error: {0}")]
    Storage(String),

    /// A cryptographic operation failed.
    #[error("cryptographic error: {0}")]
    Crypto(String),

    /// A policy decision blocked the action.
    #[error("policy denied the action: {0}")]
    PolicyDenied(String),

    /// A protocol message is invalid or unsupported.
    #[error("protocol error: {0}")]
    Protocol(String),

    /// The requested object does not exist.
    #[error("not found: {0}")]
    NotFound(String),

    /// The caller passed a value that fails validation.
    #[error("invalid input: {0}")]
    Invalid(String),

    /// The action stopped before it finished, because a caller asked.
    #[error("cancelled: {0}")]
    Cancelled(String),

    /// The resource is at its limit, and waiting would not help enough.
    #[error("busy: {0}")]
    Busy(String),

    /// A hash or a signature did not match the value that was published.
    #[error("integrity check failed: {0}")]
    Integrity(String),

    /// An internal invariant was violated.
    #[error("internal error: {0}")]
    Internal(String),
}

impl AerieError {
    /// Returns a stable machine-readable code.
    ///
    /// The code appears in the audit log and in the API error body. It never
    /// holds a secret or a path from the host.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "config",
            Self::Storage(_) => "storage",
            Self::Crypto(_) => "crypto",
            Self::PolicyDenied(_) => "policy_denied",
            Self::Protocol(_) => "protocol",
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) => "invalid",
            Self::Cancelled(_) => "cancelled",
            Self::Busy(_) => "busy",
            Self::Integrity(_) => "integrity",
            Self::Internal(_) => "internal",
        }
    }
}

impl AerieError {
    /// Returns the message without the type prefix.
    ///
    /// A refusal crosses a channel that carries its own code, so the message must
    /// not repeat the prefix when the caller rebuilds the error on the other side.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Config(text)
            | Self::Storage(text)
            | Self::Crypto(text)
            | Self::PolicyDenied(text)
            | Self::Protocol(text)
            | Self::NotFound(text)
            | Self::Invalid(text)
            | Self::Cancelled(text)
            | Self::Busy(text)
            | Self::Integrity(text)
            | Self::Internal(text) => text,
        }
    }
}

#[cfg(feature = "sqlx")]
impl From<sqlx::Error> for AerieError {
    fn from(value: sqlx::Error) -> Self {
        match value {
            sqlx::Error::RowNotFound => Self::NotFound("row".to_owned()),
            other => Self::Storage(other.to_string()),
        }
    }
}

impl From<serde_json::Error> for AerieError {
    fn from(value: serde_json::Error) -> Self {
        Self::Protocol(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable() {
        assert_eq!(AerieError::Config("x".into()).code(), "config");
        assert_eq!(AerieError::PolicyDenied("x".into()).code(), "policy_denied");
    }
}
