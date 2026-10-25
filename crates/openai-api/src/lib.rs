//! The hub-side OpenAI-compatible API.
//!
//! The error body follows the OpenAI shape so that a client library parses it
//! without a special case.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use serde::{Deserialize, Serialize};

/// The error codes that the API returns.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    /// The caller is not authenticated.
    InvalidApiKey,
    /// The request body is not valid.
    InvalidRequest,
    /// The caller is over a rate limit.
    RateLimitExceeded,
    /// The caller is over a quota.
    InsufficientQuota,
    /// The model does not exist.
    ModelNotFound,
    /// The policy refused the action, or it waits for a human.
    PolicyDenied,
    /// The hub had an internal failure.
    Internal,
}

impl ApiErrorCode {
    /// Returns the HTTP status that matches the code.
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::InvalidApiKey => 401,
            Self::InvalidRequest => 400,
            Self::RateLimitExceeded => 429,
            Self::InsufficientQuota => 402,
            Self::ModelNotFound => 404,
            Self::PolicyDenied => 403,
            Self::Internal => 500,
        }
    }
}

/// One error object.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApiErrorBody {
    /// The message. It never holds a secret or a host path.
    pub message: String,
    /// The type. Aerie uses `aerie_error`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The machine-readable code.
    pub code: String,
}

/// The response envelope for an error.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApiError {
    /// The error object.
    pub error: ApiErrorBody,
}

impl ApiError {
    /// Builds an error with the OpenAI shape.
    #[must_use]
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ApiErrorBody {
                message: message.into(),
                kind: "aerie_error".to_owned(),
                code: format!("{code:?}").to_lowercase(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_match_the_kind() {
        assert_eq!(ApiErrorCode::InvalidApiKey.http_status(), 401);
        assert_eq!(ApiErrorCode::PolicyDenied.http_status(), 403);
        assert_eq!(ApiErrorCode::Internal.http_status(), 500);
    }

    #[test]
    fn body_has_the_openai_shape() {
        let error = ApiError::new(ApiErrorCode::ModelNotFound, "no such model");
        let json = serde_json::to_string(&error).unwrap();
        assert!(json.contains(r#""type":"aerie_error""#));
        assert!(json.contains(r#""code":"modelnotfound""#));
    }
}
