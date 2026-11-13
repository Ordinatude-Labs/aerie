//! The hub-side OpenAI-compatible API.
//!
//! The types in this crate cover one `POST /v1/chat/completions` call and the
//! `GET /v1/models` discovery calls. The request parser accepts the fields that
//! the endpoint uses and ignores the extra fields that a real client sends. The
//! error body follows the OpenAI shape so that a client library parses it
//! without a special case.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use serde::{Deserialize, Serialize};

/// The largest request body that the endpoint accepts, in bytes.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The value of the `object` field in a chat completion.
pub const OBJECT: &str = "chat.completion";

/// The value of the `object` field in a streamed chat completion chunk.
pub const CHUNK_OBJECT: &str = "chat.completion.chunk";

/// The value of the `object` field in one model.
pub const MODEL_OBJECT: &str = "model";

/// The value of the `object` field in a model list.
pub const MODEL_LIST_OBJECT: &str = "list";

/// The model name that the hub serves.
pub const MODEL_NAME: &str = "aerie";

/// The owner name that the model reports.
pub const MODEL_OWNER: &str = "aerie";

/// One model that a client can use.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Model {
    /// The model identifier.
    pub id: String,
    /// The object kind. It is [`MODEL_OBJECT`].
    pub object: String,
    /// The Unix time when the entry was made, in seconds.
    pub created: i64,
    /// The owner of the model. It is [`MODEL_OWNER`].
    pub owned_by: String,
}

impl Model {
    /// Builds the entry for the Aerie model.
    #[must_use]
    pub fn aerie(created: i64) -> Self {
        Self {
            id: MODEL_NAME.to_owned(),
            object: MODEL_OBJECT.to_owned(),
            created,
            owned_by: MODEL_OWNER.to_owned(),
        }
    }
}

/// The reply to a model list request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ModelList {
    /// The object kind. It is [`MODEL_LIST_OBJECT`].
    pub object: String,
    /// The models. The hub returns one.
    pub data: Vec<Model>,
}

impl ModelList {
    /// Builds one list that holds the Aerie model.
    #[must_use]
    pub fn new(created: i64) -> Self {
        Self {
            object: MODEL_LIST_OBJECT.to_owned(),
            data: vec![Model::aerie(created)],
        }
    }
}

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
    /// The caller stopped the turn, or it stopped at a cooperative boundary.
    Cancelled,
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
            Self::Cancelled => 409,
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

/// One function that a client offers to the model.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolFunction {
    /// The function name.
    pub name: String,
    /// The description that helps the model choose the function.
    #[serde(default)]
    pub description: String,
    /// The JSON schema of the function arguments.
    #[serde(default)]
    pub parameters: serde_json::Value,
}

/// One tool that a client offers to the model.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Tool {
    /// The tool kind. Aerie accepts `function`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The function definition.
    pub function: ToolFunction,
}

/// The function that the model asks to call.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolCallFunction {
    /// The function name.
    pub name: String,
    /// The function arguments as a JSON string.
    pub arguments: String,
}

/// One call that the model asks for.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolCall {
    /// The call identifier. The client echoes it in the next turn.
    pub id: String,
    /// The tool kind. It is `function`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The function name and its arguments.
    pub function: ToolCallFunction,
}

impl ToolCall {
    /// Builds one function call.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: "function".to_owned(),
            function: ToolCallFunction {
                name: name.into(),
                arguments: arguments.into(),
            },
        }
    }
}

/// One message in a chat request or a chat reply.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChatMessage {
    /// The role: `system`, `user`, or `assistant`.
    pub role: String,
    /// The message text. It is empty when the message carries tool calls.
    pub content: String,
    /// The calls that the assistant asks for. It is absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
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
    /// The tools that the client offers to the model.
    #[serde(default)]
    pub tools: Vec<Tool>,
    /// The tool choice from the client. The endpoint accepts it and does not
    /// use it.
    #[serde(default)]
    pub tool_choice: Option<serde_json::Value>,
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

    /// Returns true when the client offered at least one tool.
    #[must_use]
    pub fn requests_tools(&self) -> bool {
        !self.tools.is_empty()
    }
}

/// One choice in a chat completion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Choice {
    /// The position of the choice. The hub always returns one choice at zero.
    pub index: u32,
    /// The reply message.
    pub message: ChatMessage,
    /// Why the provider stopped. The hub returns `stop`, or `tool_calls` when
    /// the message carries calls.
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
    /// The token usage that the provider reported.
    ///
    /// The object is always present, because a client that reads it should not
    /// have to decide what a missing one means. A provider that reports no usage
    /// gives zero counts, and the hub says so rather than estimating.
    pub usage: Usage,
}

/// The token usage of one reply.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// The tokens in the request.
    pub prompt_tokens: u64,
    /// The tokens in the reply.
    pub completion_tokens: u64,
    /// The sum of the two.
    pub total_tokens: u64,
}

impl Usage {
    /// Builds a usage from the two counts.
    #[must_use]
    pub fn new(prompt_tokens: u64, completion_tokens: u64) -> Self {
        Self {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.saturating_add(completion_tokens),
        }
    }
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
                    tool_calls: None,
                },
                finish_reason: "stop".to_owned(),
            }],
            usage: Usage::default(),
        }
    }

    /// Returns this reply with a usage object.
    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = usage;
        self
    }

    /// Builds one reply that asks the client to call one or more functions.
    ///
    /// The message content is empty, and the finish reason is `tool_calls`.
    #[must_use]
    pub fn tool_calls(
        id: String,
        model: impl Into<String>,
        created: i64,
        tool_calls: Vec<ToolCall>,
    ) -> Self {
        Self {
            id,
            object: OBJECT.to_owned(),
            created,
            model: model.into(),
            choices: vec![Choice {
                index: 0,
                message: ChatMessage {
                    role: "assistant".to_owned(),
                    content: String::new(),
                    tool_calls: Some(tool_calls),
                },
                finish_reason: "tool_calls".to_owned(),
            }],
            usage: Usage::default(),
        }
    }
}

/// The text that one streamed chunk adds to the reply.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChunkDelta {
    /// The text piece. It is absent in the final chunk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// One choice in a streamed chat completion chunk.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChunkChoice {
    /// The position of the choice. The hub always returns one choice at zero.
    pub index: u32,
    /// The text that this chunk adds.
    pub delta: ChunkDelta,
    /// Why the provider stopped. It is `None` until the final chunk.
    pub finish_reason: Option<String>,
}

/// One chunk of a streamed chat completion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChatCompletionChunk {
    /// The reply identifier. Every chunk of one reply uses the same value.
    pub id: String,
    /// The object kind. It is [`CHUNK_OBJECT`].
    pub object: String,
    /// The Unix time when the reply started, in seconds.
    pub created: i64,
    /// The model that makes the reply.
    pub model: String,
    /// The choices. The hub returns exactly one.
    pub choices: Vec<ChunkChoice>,
}

impl ChatCompletionChunk {
    /// Builds one chunk that carries a piece of the reply.
    #[must_use]
    pub fn content(id: String, model: impl Into<String>, created: i64, content: String) -> Self {
        Self {
            id,
            object: CHUNK_OBJECT.to_owned(),
            created,
            model: model.into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: ChunkDelta {
                    content: Some(content),
                },
                finish_reason: None,
            }],
        }
    }

    /// Builds the final chunk. It has an empty delta and the `stop` reason.
    #[must_use]
    pub fn finished(id: String, model: impl Into<String>, created: i64) -> Self {
        Self {
            id,
            object: CHUNK_OBJECT.to_owned(),
            created,
            model: model.into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta: ChunkDelta { content: None },
                finish_reason: Some("stop".to_owned()),
            }],
        }
    }
}

/// The value of the `object` field in one embedding.
pub const EMBEDDING_OBJECT: &str = "embedding";

/// One request to `POST /v1/embeddings`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EmbeddingRequest {
    /// The model name. The hub ignores it and uses the configured model.
    pub model: String,
    /// One text or a list of texts.
    pub input: EmbeddingInput,
}

/// The input of one embedding request.
///
/// A client may send one string or an array of strings, so the variant is
/// untagged and serde picks the shape from the JSON.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum EmbeddingInput {
    /// One text.
    Text(String),
    /// A list of texts.
    Texts(Vec<String>),
}

impl EmbeddingInput {
    /// Returns the number of texts.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Text(_) => 1,
            Self::Texts(texts) => texts.len(),
        }
    }

    /// Returns true when the input holds no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the texts as one list.
    #[must_use]
    pub fn into_texts(self) -> Vec<String> {
        match self {
            Self::Text(text) => vec![text],
            Self::Texts(texts) => texts,
        }
    }
}

/// One embedding vector.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Embedding {
    /// The object kind. It is [`EMBEDDING_OBJECT`].
    pub object: String,
    /// The position of the vector in the request input.
    pub index: u32,
    /// The vector values.
    pub embedding: Vec<f32>,
}

/// The usage of one embedding request.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct EmbeddingUsage {
    /// The prompt tokens. It is zero because the hub does not count them.
    pub prompt_tokens: u64,
    /// The total tokens. It is zero because the hub does not count them.
    pub total_tokens: u64,
}

/// The reply to one embedding request.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EmbeddingResponse {
    /// The object kind. It is [`MODEL_LIST_OBJECT`].
    pub object: String,
    /// The vectors, in input order.
    pub data: Vec<Embedding>,
    /// The model that made the vectors.
    pub model: String,
    /// The usage. The hub reports zero tokens.
    pub usage: EmbeddingUsage,
}

impl EmbeddingResponse {
    /// Builds one reply from the vectors in input order.
    #[must_use]
    pub fn new(model: impl Into<String>, vectors: Vec<Vec<f32>>) -> Self {
        let data = vectors
            .into_iter()
            .enumerate()
            .map(|(index, embedding)| Embedding {
                object: EMBEDDING_OBJECT.to_owned(),
                index: u32::try_from(index).unwrap_or(u32::MAX),
                embedding,
            })
            .collect();
        Self {
            object: MODEL_LIST_OBJECT.to_owned(),
            data,
            model: model.into(),
            usage: EmbeddingUsage::default(),
        }
    }
}

/// A refused chat request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RequestError {
    /// The body is larger than [`MAX_BODY_BYTES`].
    TooLarge,
    /// The body is not a valid chat request.
    Invalid(String),
}

impl RequestError {
    /// Returns the HTTP status that matches the refusal.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::TooLarge => 413,
            Self::Invalid(_) => 400,
        }
    }

    /// Returns the OpenAI error code that matches the refusal.
    #[must_use]
    pub const fn code(&self) -> ApiErrorCode {
        match self {
            Self::TooLarge => ApiErrorCode::PayloadTooLarge,
            Self::Invalid(_) => ApiErrorCode::InvalidRequest,
        }
    }

    /// Returns the message that the caller sees.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::TooLarge => {
                format!("the request body is larger than {MAX_BODY_BYTES} bytes")
            }
            Self::Invalid(detail) => format!("the request body is not valid: {detail}"),
        }
    }
}

/// Parses one chat request body.
///
/// A body that asks for streaming is accepted. The caller reads
/// [`ChatRequest::stream`] and answers with events.
///
/// # Errors
///
/// Returns [`RequestError::TooLarge`] when the body exceeds
/// [`MAX_BODY_BYTES`], and [`RequestError::Invalid`] when the body is not JSON
/// or does not match the request shape.
pub fn parse_request(body: &[u8]) -> Result<ChatRequest, RequestError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(RequestError::TooLarge);
    }
    serde_json::from_slice(body).map_err(|e| RequestError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
    fn the_model_list_has_the_openai_shape() {
        let json = serde_json::to_value(ModelList::new(7)).unwrap();
        assert_eq!(json["object"], MODEL_LIST_OBJECT);
        assert_eq!(json["data"][0]["id"], MODEL_NAME);
        assert_eq!(json["data"][0]["object"], MODEL_OBJECT);
        assert_eq!(json["data"][0]["created"], 7);
        assert_eq!(json["data"][0]["owned_by"], MODEL_OWNER);

        let model = serde_json::to_value(Model::aerie(7)).unwrap();
        assert_eq!(model, json["data"][0]);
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
    fn a_stream_request_is_accepted() {
        let request = parse_request(
            br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        )
        .unwrap();
        assert!(request.stream);
        assert_eq!(request.last_user_message(), Some("hi"));
    }

    #[test]
    fn a_content_chunk_has_the_openai_shape() {
        let chunk = ChatCompletionChunk::content("chatcmpl-1".to_owned(), "m", 7, "hel".to_owned());
        let json = serde_json::to_value(&chunk).unwrap();
        assert_eq!(json["object"], CHUNK_OBJECT);
        assert_eq!(json["id"], "chatcmpl-1");
        assert_eq!(json["created"], 7);
        assert_eq!(json["choices"][0]["index"], 0);
        assert_eq!(json["choices"][0]["delta"]["content"], "hel");
        assert_eq!(json["choices"][0]["finish_reason"], serde_json::Value::Null);
    }

    #[test]
    fn the_final_chunk_has_an_empty_delta() {
        let chunk = ChatCompletionChunk::finished("chatcmpl-1".to_owned(), "m", 7);
        let json = serde_json::to_value(&chunk).unwrap();
        assert_eq!(json["choices"][0]["delta"], json!({}));
        assert_eq!(json["choices"][0]["finish_reason"], "stop");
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
        assert!(json["choices"][0]["message"].get("tool_calls").is_none());
    }

    #[test]
    fn a_request_with_tools_is_accepted() {
        let request = parse_request(
            br#"{"model":"m","messages":[{"role":"user","content":"list"}],
                 "tools":[{"type":"function","function":{"name":"aerie_run",
                 "description":"run a command","parameters":{"type":"object"}}}],
                 "tool_choice":"auto"}"#,
        )
        .unwrap();
        assert!(request.requests_tools());
        assert_eq!(request.tools[0].kind, "function");
        assert_eq!(request.tools[0].function.name, "aerie_run");
        assert_eq!(request.tool_choice, Some(json!("auto")));
    }

    #[test]
    fn a_request_without_tools_offers_none() {
        let request =
            parse_request(br#"{"model":"m","messages":[{"role":"user","content":"list"}]}"#)
                .unwrap();
        assert!(!request.requests_tools());
    }

    #[test]
    fn a_tool_call_reply_has_the_openai_shape() {
        let call = ToolCall::new("call-1", "aerie_run", r#"{"argv":["uname"]}"#);
        let reply = ChatCompletion::tool_calls("chatcmpl-1".to_owned(), "m", 7, vec![call]);
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(json["choices"][0]["message"]["content"], "");
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["id"],
            "call-1"
        );
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["type"],
            "function"
        );
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "aerie_run"
        );
        assert_eq!(
            json["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            r#"{"argv":["uname"]}"#
        );
    }

    #[test]
    fn an_embedding_input_parses_one_string() {
        let request: EmbeddingRequest =
            serde_json::from_str(r#"{"model":"m","input":"one text"}"#).unwrap();
        assert_eq!(request.input.len(), 1);
        assert_eq!(request.input.into_texts(), vec!["one text".to_owned()]);
    }

    #[test]
    fn an_embedding_input_parses_an_array() {
        let request: EmbeddingRequest =
            serde_json::from_str(r#"{"model":"m","input":["a","b","c"]}"#).unwrap();
        assert_eq!(request.input.len(), 3);
        assert!(!request.input.is_empty());
        assert_eq!(
            request.input.into_texts(),
            vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]
        );
    }

    #[test]
    fn an_embedding_reply_has_the_openai_shape() {
        let reply = EmbeddingResponse::new("m", vec![vec![0.5, 0.25], vec![0.0, 1.0]]);
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json["object"], "list");
        assert_eq!(json["model"], "m");
        assert_eq!(json["data"][0]["object"], "embedding");
        assert_eq!(json["data"][0]["index"], 0);
        assert_eq!(json["data"][1]["index"], 1);
        assert_eq!(json["usage"]["prompt_tokens"], 0);
        assert_eq!(json["usage"]["total_tokens"], 0);
    }
}
