//! The hub-side OpenAI-compatible API.
//!
//! The types in this crate cover one `POST /v1/chat/completions` call. The
//! request parser accepts the fields that the endpoint uses and ignores the
//! extra fields that a real client sends. The error body follows the OpenAI
//! shape so that a client library parses it without a special case.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use serde::{Deserialize, Serialize};

/// The largest request body that the endpoint accepts, in bytes.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The value of the `object` field in a chat completion.
pub const OBJECT: &str = "chat.completion";

/// The error codes that the API returns.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    /// The caller is not authenticated.
    InvalidApiKey,
    /// The request body is not valid.
    InvalidRequest,
    /// The request body is larger than [`MAX_BODY_BYTES`].
    PayloadTooLarge,
    /// The path exists but the method does not.
    MethodNotAllowed,
    /// The path does not exist.
    NotFound,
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
            Self::PayloadTooLarge => 413,
            Self::MethodNotAllowed => 405,
            Self::NotFound => 404,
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

/// One message in a chat request or a chat reply.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChatMessage {
    /// The role: `system`, `user`, or `assistant`.
    pub role: String,
    /// The message text.
    pub content: String,
}

/// One request to `POST /v1/chat/completions`.
///
/// Unknown fields are ignored, because a real client sends fields that the
/// endpoint does not use.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChatRequest {
    /// The model name. The hub ignores it and uses the configured model.
    pub model: String,
    /// The conversation so far.
    pub messages: Vec<ChatMessage>,
    /// True when the client asked for server-sent events.
    #[serde(default)]
    pub stream: bool,
}

impl ChatRequest {
    /// Returns the text of the last user message.
    #[must_use]
    pub fn last_user_message(&self) -> Option<&str> {
        self.messages
            .iter()
            .rev()
            .find(|message| message.role.eq_ignore_ascii_case("user"))
            .map(|message| message.content.as_str())
    }
}

/// One choice in a chat completion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Choice {
    /// The position of the choice. The hub always returns one choice at zero.
    pub index: u32,
    /// The reply message.
    pub message: ChatMessage,
    /// Why the provider stopped. The hub returns `stop`.
    pub finish_reason: String,
}

/// One non-streaming reply to a chat request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChatCompletion {
    /// The reply identifier.
    pub id: String,
    /// The object kind. It is [`OBJECT`].
    pub object: String,
    /// The Unix time when the reply was made, in seconds.
    pub created: i64,
    /// The model that made the reply.
    pub model: String,
    /// The choices. The hub returns exactly one.
    pub choices: Vec<Choice>,
}

impl ChatCompletion {
    /// Builds one reply with a single choice and the `stop` finish reason.
    #[must_use]
    pub fn new(id: String, model: impl Into<String>, created: i64, content: String) -> Self {
        Self {
            id,
            object: OBJECT.to_owned(),
            created,
            model: model.into(),
            choices: vec![Choice {
                index: 0,
                message: ChatMessage {
                    role: "assistant".to_owned(),
                    content,
                },
                finish_reason: "stop".to_owned(),
            }],
        }
    }
}

/// A refused chat request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RequestError {
    /// The body is larger than [`MAX_BODY_BYTES`].
    TooLarge,
    /// The body asked for streaming.
    Streaming,
    /// The body is not a valid chat request.
    Invalid(String),
}

impl RequestError {
    /// Returns the HTTP status that matches the refusal.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::TooLarge => 413,
            Self::Streaming | Self::Invalid(_) => 400,
        }
    }

    /// Returns the OpenAI error code that matches the refusal.
    #[must_use]
    pub const fn code(&self) -> ApiErrorCode {
        match self {
            Self::TooLarge => ApiErrorCode::PayloadTooLarge,
            Self::Streaming | Self::Invalid(_) => ApiErrorCode::InvalidRequest,
        }
    }

    /// Returns the message that the caller sees.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::TooLarge => {
                format!("the request body is larger than {MAX_BODY_BYTES} bytes")
            }
            Self::Streaming => "streaming is not implemented".to_owned(),
            Self::Invalid(detail) => format!("the request body is not valid: {detail}"),
        }
    }
}

/// Parses one chat request body.
///
/// # Errors
///
/// Returns [`RequestError::TooLarge`] when the body exceeds
/// [`MAX_BODY_BYTES`], [`RequestError::Streaming`] when the body asks for
/// streaming, and [`RequestError::Invalid`] when the body is not JSON or does
/// not match the request shape.
pub fn parse_request(body: &[u8]) -> Result<ChatRequest, RequestError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(RequestError::TooLarge);
    }
    let request: ChatRequest =
        serde_json::from_slice(body).map_err(|e| RequestError::Invalid(e.to_string()))?;
    if request.stream {
        return Err(RequestError::Streaming);
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_match_the_kind() {
        assert_eq!(ApiErrorCode::InvalidApiKey.http_status(), 401);
        assert_eq!(ApiErrorCode::PolicyDenied.http_status(), 403);
        assert_eq!(ApiErrorCode::PayloadTooLarge.http_status(), 413);
        assert_eq!(ApiErrorCode::Internal.http_status(), 500);
    }

    #[test]
    fn body_has_the_openai_shape() {
        let error = ApiError::new(ApiErrorCode::ModelNotFound, "no such model");
        let json = serde_json::to_string(&error).unwrap();
        assert!(json.contains(r#""type":"aerie_error""#));
        assert!(json.contains(r#""code":"modelnotfound""#));
    }

    #[test]
    fn a_request_with_extra_fields_is_accepted() {
        let request = parse_request(
            br#"{"model":"m","messages":[{"role":"user","content":"hi"}],
                 "temperature":0.2,"stream":false}"#,
        )
        .unwrap();
        assert_eq!(request.last_user_message(), Some("hi"));
    }

    #[test]
    fn a_stream_request_is_refused() {
        let error = parse_request(
            br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        )
        .unwrap_err();
        assert_eq!(error.http_status(), 400);
        assert_eq!(error.message(), "streaming is not implemented");
    }

    #[test]
    fn a_large_body_is_refused() {
        let body = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(parse_request(&body).unwrap_err(), RequestError::TooLarge);
    }

    #[test]
    fn a_reply_has_one_stopped_choice() {
        let reply = ChatCompletion::new("chatcmpl-1".to_owned(), "m", 7, "hello".to_owned());
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["object"], OBJECT);
        assert_eq!(json["choices"][0]["message"]["role"], "assistant");
        assert_eq!(json["choices"][0]["message"]["content"], "hello");
        assert_eq!(json["choices"][0]["finish_reason"], "stop");
    }
}
