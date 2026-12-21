//! An OpenAI-compatible chat client.
//!
//! The client sends one request and reads one reply. It uses the TLS stack
//! that the workspace already uses: rustls with the public roots. The key
//! lives in [`SecretKey`], so a log line or an error cannot show it.
//!
//! A remote plaintext base URL is refused. A loopback address may use
//! `http://`, because the traffic does not leave the machine.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use aerie_core::{AerieError, Result};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde_json::json;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroize;

use crate::Message;
use crate::{is_loopback_url, is_transport_safe_url};

/// The time allowed for one request and its reply.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The largest response that the client reads.
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// The largest provider message that an error keeps.
const MAX_PROVIDER_MESSAGE: usize = 500;

/// The largest response header block the streaming client accepts.
const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;

/// An API key that never appears in a log.
///
/// `Debug` prints `Secret(<redacted>)`. The buffer is zeroed on drop.
pub struct SecretKey {
    inner: String,
}

impl SecretKey {
    /// Wraps a key.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            inner: value.into(),
        }
    }

    /// Returns the key for the one request that needs it.
    ///
    /// Do not store the result.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.inner
    }

    /// Returns true when the key is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.inner.zeroize();
    }
}

/// The shape a provider reads the reasoning effort in.
///
/// The effort's level is the same everywhere; only the key that carries it differs. OpenRouter documents a
/// unified `reasoning` object, OpenAI and most OpenAI-compatible servers read a top-level
/// `reasoning_effort`, and a compatible endpoint that does not know the field rejects it, so it is omitted.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReasoningDialect {
    /// A top-level `"reasoning_effort": <level>`.
    #[default]
    OpenAi,
    /// OpenRouter's `"reasoning": {"effort": <level>}`.
    OpenRouter,
    /// No key at all.
    Omitted,
}

impl ReasoningDialect {
    /// The dialect as the store and the provider surface spell it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::Omitted => "omitted",
        }
    }

    /// Reads a dialect, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "openai" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            "omitted" => Some(Self::Omitted),
            _ => None,
        }
    }
}

impl fmt::Display for ReasoningDialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The configuration for one provider endpoint.
#[derive(Debug)]
pub struct Config {
    /// The base URL, for example `https://api.example.com/v1`.
    pub base_url: String,
    /// The API key.
    pub api_key: SecretKey,
    /// The model identifier.
    pub model: String,
    /// The reasoning effort this request asks for, or `None` for the provider's default.
    ///
    /// The value is opaque: `none`, `minimal`, `low`, `medium`, `high`, and `xhigh` are the levels
    /// Hermes exposes, and a provider clamps a level it does not support. An empty value sends no
    /// `reasoning_effort` key at all, which is the request every caller that predates this field
    /// sends.
    pub reasoning_effort: Option<String>,
    /// The shape this provider reads the reasoning effort in.
    ///
    /// The level is passed through unchanged: a provider clamps or refuses a level it does not
    /// support, and Aerie does not guess a model's ladder. [`ReasoningDialect::Omitted`] sends no key
    /// because a strict OpenAI-compatible endpoint may reject a field it does not know.
    pub reasoning_dialect: ReasoningDialect,
    /// The tools the model may call, in the order they are offered.
    ///
    /// Empty is a request with no tools, which is what every caller that predates this field sends:
    /// the JSON omits the key entirely, so a provider sees the same request it always did.
    pub tools: Vec<crate::ToolSpec>,
    /// Extra headers the provider needs, such as Azure OpenAI's `api-key`.
    ///
    /// They are written beside the client's own headers and are never allowed to replace one: a
    /// header that would change the request's framing or its credential is refused by `validate`,
    /// because a configuration form is not the place to smuggle a second `Authorization`.
    pub headers: Vec<(String, String)>,
}

impl Config {
    /// Checks the base URL, the key, and the model.
    ///
    /// An empty key is allowed only for a loopback endpoint. A local server that needs no key is a
    /// real deployment — Ollama answers on `127.0.0.1` and authenticates nothing — and the rule
    /// that makes it safe is the transport rather than the credential: the request never leaves
    /// the machine, so there is nothing for a key to protect. A remote endpoint with no key is
    /// refused, because a stranger's server that accepts anonymous calls is not a provider anybody
    /// should be spending against by accident.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the base URL is plaintext and remote, when the key is
    /// empty and the endpoint is not loopback, or when the model is empty.
    pub fn validate(&self) -> Result<()> {
        if !is_transport_safe_url(&self.base_url) {
            return Err(AerieError::Config(format!(
                "the provider base URL must use https, unless it is loopback: {}",
                self.base_url
            )));
        }
        if self.api_key.is_empty() && !is_loopback_url(&self.base_url) {
            return Err(AerieError::Config(format!(
                "the provider key is empty, and {} is not loopback: a remote endpoint needs a key",
                self.base_url
            )));
        }
        if self.model.trim().is_empty() {
            return Err(AerieError::Config("the provider model is empty".to_owned()));
        }
        if self.headers.len() > MAX_HEADERS {
            return Err(AerieError::Config(format!(
                "a provider may carry at most {MAX_HEADERS} extra headers"
            )));
        }
        for (name, value) in &self.headers {
            if !valid_header_name(name) {
                return Err(AerieError::Config(format!(
                    "{name:?} is not a header name: a name is letters, digits, and - _ . and a few symbols, with no space or colon"
                )));
            }
            if RESERVED_HEADERS
                .iter()
                .any(|reserved| reserved.eq_ignore_ascii_case(name))
            {
                return Err(AerieError::Config(format!(
                    "{name} is set by the client and cannot be replaced"
                )));
            }
            if value.len() > MAX_HEADER_BYTES
                || value
                    .bytes()
                    .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
            {
                return Err(AerieError::Config(format!(
                    "the value of {name} has a control character or is over {MAX_HEADER_BYTES} bytes"
                )));
            }
        }
        Ok(())
    }
}

/// The most extra headers one provider may carry.
pub const MAX_HEADERS: usize = 16;

/// The longest value one extra header may carry.
pub const MAX_HEADER_BYTES: usize = 8 * 1024;

/// Headers the client writes itself. A configuration that tried to replace one is refused: the
/// request's framing and its credential are not a provider's to redefine.
const RESERVED_HEADERS: [&str; 8] = [
    "host",
    "content-length",
    "connection",
    "transfer-encoding",
    "upgrade",
    "authorization",
    "content-type",
    "accept",
];

/// True when the text is an HTTP field name (RFC 9110's `token`).
fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// One request that is ready to send.
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedRequest {
    /// The full URL.
    pub url: String,
    /// The JSON body.
    pub body: String,
    /// The extra headers, in the order they were configured.
    pub headers: Vec<(String, String)>,
}

/// One message in the shape the provider reads.
///
/// The workspace's own [`Message`] is a Rust enum, and two of its variants do not look like the
/// provider's JSON: an assistant's calls are `[{id, name, arguments}]` here and
/// `[{id, type, function:{name, arguments}}]` there, and `content` may be `null` beside calls. The
/// translation lives in this function so there is one place that speaks the provider's dialect.
#[must_use]
pub fn message_json(message: &Message) -> serde_json::Value {
    match message {
        Message::System { content } => json!({ "role": "system", "content": content }),
        Message::User { content } => json!({ "role": "user", "content": content }),
        Message::Assistant {
            content,
            tool_calls,
        } => {
            if tool_calls.is_empty() {
                json!({ "role": "assistant", "content": content })
            } else {
                json!({
                    "role": "assistant",
                    // A provider that is told `""` beside calls reads it as a reply; the field is
                    // absent when the model said nothing, which is what it sent.
                    "content": if content.is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::Value::String(content.clone())
                    },
                    "tool_calls": tool_calls
                        .iter()
                        .map(|call| json!({
                            "id": call.id,
                            "type": "function",
                            "function": {
                                "name": call.name,
                                "arguments": call.arguments,
                            }
                        }))
                        .collect::<Vec<_>>(),
                })
            }
        }
        Message::Tool {
            tool_call_id,
            content,
        } => json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content }),
    }
}

/// Builds the URL and the JSON body for one call, without a network.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the configuration fails validation or
/// the base URL does not parse. Returns [`AerieError::Internal`] when the body
/// cannot be encoded.
pub fn prepare(config: &Config, messages: &[Message]) -> Result<PreparedRequest> {
    prepare_with_stream(config, messages, false)
}

/// Builds the URL and JSON body for one streaming chat request, without a network.
///
/// # Errors
///
/// Returns the same errors as [`prepare`].
pub fn prepare_streaming(config: &Config, messages: &[Message]) -> Result<PreparedRequest> {
    prepare_with_stream(config, messages, true)
}

fn prepare_with_stream(
    config: &Config,
    messages: &[Message],
    stream: bool,
) -> Result<PreparedRequest> {
    config.validate()?;
    let endpoint = Endpoint::parse(&config.base_url)?;
    let mut request = json!({
        "model": config.model,
        "messages": messages.iter().map(message_json).collect::<Vec<_>>(),
    });
    if stream {
        request["stream"] = serde_json::Value::Bool(true);
    }
    if !config.tools.is_empty() {
        // The OpenAI shape: `[{"type":"function","function":{name,description,parameters}}]`. It is
        // written here rather than derived from `ToolSpec`, because this is the only place that speaks
        // the provider's dialect and a second derivation is a second chance to disagree (ADR 0044).
        request["tools"] = serde_json::Value::Array(
            config
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        }
                    })
                })
                .collect(),
        );
    }
    if let Some(effort) = config
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
    {
        // An empty value is the provider's default and sends no key, so a routine that says nothing
        // produces the request it produced before this field existed.
        match config.reasoning_dialect {
            ReasoningDialect::OpenAi => {
                request["reasoning_effort"] = serde_json::Value::String(effort.to_owned());
            }
            ReasoningDialect::OpenRouter => {
                // OpenRouter's documented unified shape: the level sits inside a `reasoning` object.
                request["reasoning"] = json!({ "effort": effort });
            }
            ReasoningDialect::Omitted => {}
        }
    }
    let body = serde_json::to_string(&request)
        .map_err(|e| AerieError::Internal(format!("cannot encode the provider request: {e}")))?;
    Ok(PreparedRequest {
        url: endpoint.url(),
        body,
        headers: config.headers.clone(),
    })
}

/// Builds the URL and the JSON body for one embedding call, without a network.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the configuration fails validation or
/// the base URL does not parse. Returns [`AerieError::Internal`] when the body
/// cannot be encoded.
pub fn prepare_embeddings(config: &Config, input: &[String]) -> Result<PreparedRequest> {
    config.validate()?;
    let endpoint = Endpoint::parse(&config.base_url)?;
    let body = serde_json::to_string(&json!({
        "model": config.model,
        "input": input,
    }))
    .map_err(|e| AerieError::Internal(format!("cannot encode the embedding request: {e}")))?;
    Ok(PreparedRequest {
        url: endpoint.url_with("embeddings"),
        body,
        headers: config.headers.clone(),
    })
}

/// Sends one chat request and returns the reply text.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the configuration is invalid, the
/// connection or the TLS handshake fails, the provider answers with a non-2xx
/// status, or the response holds no reply. The message never holds the key.
pub async fn complete(config: &Config, messages: &[Message]) -> Result<String> {
    Ok(complete_with_usage(config, messages).await?.0)
}

/// Sends one chat request and returns the reply with its token usage.
///
/// A provider that reports no `usage` object gives zero counts, which is what
/// the response says and not an estimate: the hub does not count tokens itself,
/// because a count that disagrees with the provider's is worse than a zero.
///
/// # Errors
///
/// Returns the same errors as [`complete`].
pub async fn complete_with_usage(
    config: &Config,
    messages: &[Message],
) -> Result<(String, crate::TokenUsage)> {
    let (assistant, usage) = complete_with_tool_calls(config, messages).await?;
    Ok((assistant.content, usage))
}

/// Sends one chat request and returns the assistant's turn: its text and its tool calls.
///
/// This is what a tool loop needs, because a model that asks for a tool says little or nothing, and a
/// client that returned only `content` would report an empty reply and drop the request.
///
/// # Errors
///
/// Returns the same errors as [`complete`].
pub async fn complete_with_tool_calls(
    config: &Config,
    messages: &[Message],
) -> Result<(crate::Assistant, crate::TokenUsage)> {
    let prepared = prepare(config, messages)?;
    let endpoint = Endpoint::parse(&config.base_url)?;
    let path = endpoint.request_path();
    let exchange = exchange(&endpoint, &prepared, config.api_key.expose(), &path);
    let raw = timed(exchange).await?;
    let body = decode_body(&raw, config.api_key.expose())?;
    let value: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| AerieError::Config(format!("the provider response is not JSON: {e}")))?;
    let assistant = assistant_in(&value)?;
    Ok((assistant, usage_of(&value)))
}

/// Sends one streaming chat request and returns the reply text with its token usage.
///
/// Content deltas are passed to `on_delta` as they arrive. A provider that answers plain JSON
/// instead of an event stream still returns its reply and usage, and emits no deltas.
///
/// # Errors
///
/// Returns the same errors as [`complete`].
pub async fn complete_streaming(
    config: &Config,
    messages: &[Message],
    on_delta: impl FnMut(&str),
) -> Result<(String, crate::TokenUsage)> {
    let (assistant, usage) = complete_streaming_with_tool_calls(config, messages, on_delta).await?;
    Ok((assistant.content, usage))
}

/// Sends one streaming chat request and returns the assistant's turn and usage.
///
/// The request asks the provider for `"stream": true` and reads the response incrementally. SSE
/// `data:` events are parsed as they arrive, content deltas go to `on_delta`, and tool-call deltas
/// are accumulated by index. A plain JSON response (a provider that ignored the stream flag) is
/// parsed by the non-streaming shape and emits no deltas.
///
/// # Errors
///
/// Returns the same errors as [`complete`]. The error never contains the API key.
pub async fn complete_streaming_with_tool_calls(
    config: &Config,
    messages: &[Message],
    mut on_delta: impl FnMut(&str),
) -> Result<(crate::Assistant, crate::TokenUsage)> {
    let prepared = prepare_streaming(config, messages)?;
    let endpoint = Endpoint::parse(&config.base_url)?;
    let path = endpoint.request_path();
    let key = config.api_key.expose();
    let stream = streaming_exchange(&endpoint, &prepared, key, &path, &mut on_delta);
    let answer = tokio::time::timeout(REQUEST_TIMEOUT, stream)
        .await
        .map_err(|_| {
            AerieError::Config(format!(
                "the provider did not answer within {} s",
                REQUEST_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|error| match error {
            AerieError::Config(text) => AerieError::Config(redact(&text, key)),
            other => other,
        })?;
    Ok(answer)
}

/// One accumulated tool-call delta.
#[derive(Clone, Debug, Default)]
struct AccumCall {
    id: String,
    name: String,
    arguments: String,
}

/// Accumulates content, tool-call deltas, and usage from a stream.
#[derive(Debug, Default)]
struct StreamAccumulator {
    content: String,
    tool_calls: Vec<Option<AccumCall>>,
    usage: crate::TokenUsage,
    events: u32,
    done: bool,
}

impl StreamAccumulator {
    fn apply_json(
        &mut self,
        value: &serde_json::Value,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        if let Some(message) = provider_error_message(value) {
            return Err(AerieError::Config(format!(
                "the provider stream reported an error: {message}"
            )));
        }
        if value.get("usage").is_some_and(|usage| !usage.is_null()) {
            self.usage = usage_of(value);
        }
        let Some(choice) = value
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .and_then(|choices| choices.first())
        else {
            self.events = self.events.saturating_add(1);
            return Ok(());
        };
        if let Some(delta) = choice.get("delta") {
            if let Some(text) = delta.get("content").and_then(serde_json::Value::as_str)
                && !text.is_empty()
            {
                self.content.push_str(text);
                on_delta(text);
            }
            if let Some(calls) = delta
                .get("tool_calls")
                .and_then(serde_json::Value::as_array)
            {
                for (position, call) in calls.iter().enumerate() {
                    let index = call
                        .get("index")
                        .and_then(serde_json::Value::as_u64)
                        .map_or(position, |index| {
                            usize::try_from(index).unwrap_or(usize::MAX)
                        });
                    if self.tool_calls.len() <= index {
                        self.tool_calls.resize(index + 1, None);
                    }
                    let slot = self.tool_calls[index].get_or_insert_with(AccumCall::default);
                    if let Some(id) = call
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| !id.is_empty())
                        && slot.id.is_empty()
                    {
                        slot.id = id.to_owned();
                    }
                    if let Some(function) = call.get("function") {
                        if let Some(name) = function
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .filter(|name| !name.is_empty())
                        {
                            // Some providers split the name across deltas; others repeat the full
                            // name on the closing chunk. Append only when it adds characters.
                            if slot.name.is_empty() {
                                slot.name.push_str(name);
                            } else if slot.name != name {
                                slot.name.push_str(name);
                            }
                        }
                        if let Some(arguments) = function.get("arguments") {
                            match arguments {
                                serde_json::Value::String(text) => slot.arguments.push_str(text),
                                serde_json::Value::Null => {}
                                other => slot.arguments.push_str(&other.to_string()),
                            }
                        }
                    }
                }
            }
        }
        self.events = self.events.saturating_add(1);
        Ok(())
    }

    fn into_parts(self) -> (crate::Assistant, crate::TokenUsage) {
        let tool_calls = self
            .tool_calls
            .into_iter()
            .flatten()
            .map(|call| crate::ToolCall {
                id: call.id,
                name: call.name,
                arguments: call.arguments,
            })
            .collect();
        (
            crate::Assistant {
                content: self.content,
                tool_calls,
            },
            self.usage,
        )
    }
}

/// Reads one provider error message from a JSON value.
fn provider_error_message(value: &serde_json::Value) -> Option<String> {
    let error = value.get("error")?;
    if error.is_null() {
        return None;
    }
    Some(
        error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| error.as_str().map(str::to_owned))
            .unwrap_or_else(|| error.to_string()),
    )
}

/// Parses Server-Sent Events incrementally into `StreamAccumulator`.
#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    fn feed(
        &mut self,
        bytes: &[u8],
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        for &byte in bytes {
            if accumulator.done {
                break;
            }
            if byte == b'\n' {
                self.complete_line(accumulator, on_delta)?;
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn finish(
        &mut self,
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        if accumulator.done {
            return Ok(());
        }
        if !self.line.is_empty() {
            self.complete_line(accumulator, on_delta)?;
        }
        self.dispatch(accumulator, on_delta)
    }

    fn complete_line(
        &mut self,
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        let mut bytes = std::mem::take(&mut self.line);
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| AerieError::Config("the provider stream is not UTF-8".to_owned()))?;
        if text.is_empty() {
            return self.dispatch(accumulator, on_delta);
        }
        if text.starts_with(':') {
            return Ok(());
        }
        if let Some(rest) = text.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            self.data.push(value.to_owned());
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        if self.data.is_empty() {
            return Ok(());
        }
        let data = self.data.join("\n");
        self.data.clear();
        if data.trim() == "[DONE]" {
            accumulator.done = true;
            return Ok(());
        }
        let value: serde_json::Value = serde_json::from_str(&data).map_err(|e| {
            AerieError::Config(format!("the provider stream event is not JSON: {e}"))
        })?;
        accumulator.apply_json(&value, on_delta)
    }
}

/// Whether a streamed body is SSE or a plain JSON fallback.
enum StreamMode {
    Undecided(Vec<u8>),
    Sse(SseParser),
    Json(Vec<u8>),
}

impl StreamMode {
    fn new(content_type: &str) -> Self {
        let lower = content_type.to_ascii_lowercase();
        if lower.contains("text/event-stream") {
            Self::Sse(SseParser::default())
        } else if lower.contains("json") {
            Self::Json(Vec::new())
        } else {
            Self::Undecided(Vec::new())
        }
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<bool> {
        match self {
            Self::Sse(parser) => {
                parser.feed(chunk, accumulator, on_delta)?;
                Ok(accumulator.done)
            }
            Self::Json(buffer) => {
                buffer.extend_from_slice(chunk);
                Ok(false)
            }
            Self::Undecided(buffer) => {
                buffer.extend_from_slice(chunk);
                let Some(first) = buffer
                    .iter()
                    .copied()
                    .find(|byte| !byte.is_ascii_whitespace())
                else {
                    return Ok(false);
                };
                if first == b'{' || first == b'[' {
                    let data = std::mem::take(buffer);
                    *self = Self::Json(data);
                    Ok(false)
                } else {
                    let data = std::mem::take(buffer);
                    let mut parser = SseParser::default();
                    parser.feed(&data, accumulator, on_delta)?;
                    *self = Self::Sse(parser);
                    Ok(accumulator.done)
                }
            }
        }
    }

    fn finish(
        &mut self,
        accumulator: &mut StreamAccumulator,
        on_delta: &mut impl FnMut(&str),
    ) -> Result<()> {
        if let Self::Sse(parser) = self {
            if !accumulator.done {
                parser.finish(accumulator, on_delta)?;
            }
            return Ok(());
        }
        if let Self::Undecided(buffer) = self {
            let data = std::mem::take(buffer);
            *self = Self::Json(data);
        }
        Ok(())
    }
}

/// How the response body is framed.
enum BodyChunking {
    Chunked,
    Length(usize),
    UntilClose,
}

/// Reads a response body incrementally, calling `on_chunk` for each available piece.
///
/// Returning `true` from `on_chunk` stops reading early, which is what `[DONE]` does.
async fn read_stream_body<R, F>(
    reader: &mut R,
    chunking: BodyChunking,
    mut on_chunk: F,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    F: FnMut(&[u8]) -> Result<bool>,
{
    let mut total: u64 = 0;
    match chunking {
        BodyChunking::Chunked => loop {
            let mut size_line = Vec::new();
            let read = reader
                .read_until(b'\n', &mut size_line)
                .await
                .map_err(|e| AerieError::Config(format!("cannot read the provider reply: {e}")))?;
            if read == 0 {
                return Err(AerieError::Config(
                    "the provider sent a truncated chunk header".to_owned(),
                ));
            }
            let text = std::str::from_utf8(&size_line).map_err(|_| {
                AerieError::Config("the provider sent a chunk header that is not UTF-8".to_owned())
            })?;
            let line = text.trim_end_matches(['\r', '\n']);
            let size_text = line.split(';').next().unwrap_or(line).trim();
            let size = usize::from_str_radix(size_text, 16).map_err(|_| {
                AerieError::Config(format!(
                    "the provider sent an invalid chunk size: {size_text}"
                ))
            })?;
            if size == 0 {
                loop {
                    let mut trailer = Vec::new();
                    let read = reader.read_until(b'\n', &mut trailer).await.map_err(|e| {
                        AerieError::Config(format!("cannot read the provider reply: {e}"))
                    })?;
                    if read == 0 {
                        break;
                    }
                    let text = std::str::from_utf8(&trailer).map_err(|_| {
                        AerieError::Config(
                            "the provider sent a chunk header that is not UTF-8".to_owned(),
                        )
                    })?;
                    if text.trim_end_matches(['\r', '\n']).is_empty() {
                        break;
                    }
                }
                break;
            }
            total = total.saturating_add(size as u64);
            if total > MAX_RESPONSE_BYTES {
                return Err(AerieError::Config(format!(
                    "the provider response is over {MAX_RESPONSE_BYTES} bytes"
                )));
            }
            let mut chunk = vec![0_u8; size];
            reader.read_exact(&mut chunk).await.map_err(|_| {
                AerieError::Config("the provider sent a truncated chunk".to_owned())
            })?;
            let mut terminator = Vec::new();
            let read = reader
                .read_until(b'\n', &mut terminator)
                .await
                .map_err(|e| AerieError::Config(format!("cannot read the provider reply: {e}")))?;
            if read == 0 {
                return Err(AerieError::Config(
                    "the provider sent a truncated chunk".to_owned(),
                ));
            }
            let text = std::str::from_utf8(&terminator).map_err(|_| {
                AerieError::Config("the provider sent a chunk header that is not UTF-8".to_owned())
            })?;
            if !text.is_empty() && text != "\r\n" && text != "\n" {
                return Err(AerieError::Config(
                    "the provider sent an invalid chunk terminator".to_owned(),
                ));
            }
            if on_chunk(&chunk)? {
                break;
            }
        },
        BodyChunking::Length(length) => {
            let mut remaining = length;
            let mut buffer = [0_u8; 8192];
            while remaining > 0 {
                let max = remaining.min(buffer.len());
                let read = reader.read(&mut buffer[..max]).await.map_err(|e| {
                    AerieError::Config(format!("cannot read the provider reply: {e}"))
                })?;
                if read == 0 {
                    return Err(AerieError::Config(format!(
                        "the provider response is shorter than its content length ({length} bytes)"
                    )));
                }
                remaining -= read;
                total = total.saturating_add(read as u64);
                if total > MAX_RESPONSE_BYTES {
                    return Err(AerieError::Config(format!(
                        "the provider response is over {MAX_RESPONSE_BYTES} bytes"
                    )));
                }
                if on_chunk(&buffer[..read])? {
                    break;
                }
            }
        }
        BodyChunking::UntilClose => {
            let mut buffer = [0_u8; 8192];
            loop {
                let read = reader.read(&mut buffer).await.map_err(|e| {
                    AerieError::Config(format!("cannot read the provider reply: {e}"))
                })?;
                if read == 0 {
                    break;
                }
                total = total.saturating_add(read as u64);
                if total > MAX_RESPONSE_BYTES {
                    return Err(AerieError::Config(format!(
                        "the provider response is over {MAX_RESPONSE_BYTES} bytes"
                    )));
                }
                if on_chunk(&buffer[..read])? {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Sends one streaming request and reads the response incrementally.
async fn streaming_exchange<F: FnMut(&str)>(
    endpoint: &Endpoint,
    request: &PreparedRequest,
    key: &str,
    path: &str,
    on_delta: &mut F,
) -> Result<(crate::Assistant, crate::TokenUsage)> {
    let mut stream = connect(endpoint).await?;
    let extra: String = request
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        path,
        endpoint.host_header(),
        request.body.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| AerieError::Config(format!("cannot send the provider request: {e}")))?;
    stream
        .write_all(request.body.as_bytes())
        .await
        .map_err(|e| AerieError::Config(format!("cannot send the provider body: {e}")))?;
    stream
        .flush()
        .await
        .map_err(|e| AerieError::Config(format!("cannot flush the provider request: {e}")))?;
    let mut reader = BufReader::new(stream);

    let mut status_line = String::new();
    let read = reader
        .read_line(&mut status_line)
        .await
        .map_err(|e| AerieError::Config(format!("cannot read the provider reply: {e}")))?;
    if read == 0 {
        return Err(AerieError::Config(
            "the provider sent an empty status line".to_owned(),
        ));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or_else(|| {
            AerieError::Config(format!(
                "the provider sent an invalid status line: {}",
                status_line.trim()
            ))
        })?;
    let mut content_type = String::new();
    let mut content_length = None;
    let mut chunked = false;
    let mut header_bytes = status_line.len();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.map_err(|_| {
            AerieError::Config("the provider sent response headers that are not UTF-8".to_owned())
        })?;
        if read == 0 {
            return Err(AerieError::Config(
                "the provider response has no header terminator".to_owned(),
            ));
        }
        header_bytes += read;
        if header_bytes > MAX_RESPONSE_HEADER_BYTES {
            return Err(AerieError::Config(
                "the provider response headers are too large".to_owned(),
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = value.parse::<usize>().ok();
            }
            if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
            if name == "content-type" {
                content_type = value.to_owned();
            }
        }
    }
    let chunking = if chunked {
        BodyChunking::Chunked
    } else if let Some(length) = content_length {
        BodyChunking::Length(length)
    } else {
        BodyChunking::UntilClose
    };

    if !(200..300).contains(&status) {
        let mut body = Vec::new();
        read_stream_body(&mut reader, chunking, |chunk| {
            body.extend_from_slice(chunk);
            Ok(false)
        })
        .await?;
        return Err(AerieError::Config(format!(
            "the provider returned HTTP {status}: {}",
            redact(&provider_message(&body), key)
        )));
    }

    let mut mode = StreamMode::new(&content_type);
    let mut accumulator = StreamAccumulator::default();
    read_stream_body(&mut reader, chunking, |chunk| {
        mode.feed(chunk, &mut accumulator, on_delta)
    })
    .await?;
    mode.finish(&mut accumulator, on_delta)?;
    match mode {
        StreamMode::Json(buffer) => {
            let value: serde_json::Value = serde_json::from_slice(&buffer).map_err(|e| {
                AerieError::Config(format!("the provider response is not JSON: {e}"))
            })?;
            if let Some(message) = provider_error_message(&value) {
                return Err(AerieError::Config(format!(
                    "the provider returned an error: {message}"
                )));
            }
            let assistant = assistant_in(&value)?;
            Ok((assistant, usage_of(&value)))
        }
        StreamMode::Sse(_) => {
            if accumulator.events == 0 {
                return Err(AerieError::Config(
                    "the provider stream had no data events".to_owned(),
                ));
            }
            Ok(accumulator.into_parts())
        }
        StreamMode::Undecided(_) => unreachable!("finish turns an undecided body into JSON"),
    }
}

/// Reads the assistant message out of a reply, including the calls it asked for.
///
/// A provider names the call's arguments as JSON *text*, not as an object, and the text is what the
/// caller validates; this keeps it as it arrived rather than parsing it into something a caller would
/// have to re-serialise to hash.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the reply has no message at all.
pub fn assistant_in(value: &serde_json::Value) -> Result<crate::Assistant> {
    let message = value
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .ok_or_else(|| {
            AerieError::Config("the provider response has no choices[0].message".to_owned())
        })?;
    let content = message
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let tool_calls = message
        .get("tool_calls")
        .and_then(serde_json::Value::as_array)
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| {
                    let function = call.get("function")?;
                    Some(crate::ToolCall {
                        id: call.get("id")?.as_str()?.to_owned(),
                        name: function.get("name")?.as_str()?.to_owned(),
                        // A provider that sends an object instead of text is encoded back to text,
                        // so a caller always has the one shape.
                        arguments: match function.get("arguments")? {
                            serde_json::Value::String(text) => text.clone(),
                            other => other.to_string(),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(crate::Assistant {
        content,
        tool_calls,
    })
}

/// Sends one embedding request and returns one vector per input.
///
/// The transport follows the same rules as [`complete`]: TLS for a remote
/// host, plaintext only on loopback, and the key never in an error.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the configuration is invalid, the
/// connection or the TLS handshake fails, the provider answers with a non-2xx
/// status, or the response holds no embedding. The message never holds the key.
pub async fn embed(config: &Config, input: &[String]) -> Result<Vec<Vec<f32>>> {
    let prepared = prepare_embeddings(config, input)?;
    let endpoint = Endpoint::parse(&config.base_url)?;
    let path = endpoint.path_with("embeddings");
    let exchange = exchange(&endpoint, &prepared, config.api_key.expose(), &path);
    let raw = timed(exchange).await?;
    decode_embeddings(&raw, config.api_key.expose())
}

/// Runs one exchange with the request timeout.
async fn timed(exchange: impl std::future::Future<Output = Result<Vec<u8>>>) -> Result<Vec<u8>> {
    tokio::time::timeout(REQUEST_TIMEOUT, exchange)
        .await
        .map_err(|_| {
            AerieError::Config(format!(
                "the provider did not answer within {} s",
                REQUEST_TIMEOUT.as_secs()
            ))
        })?
}

/// One parsed base URL.
#[derive(Debug, Eq, PartialEq)]
struct Endpoint {
    host: String,
    port: u16,
    tls: bool,
    path: String,
}

impl Endpoint {
    fn parse(base_url: &str) -> Result<Self> {
        let (tls, rest) = if let Some(rest) = base_url.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = base_url.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(AerieError::Config(
                "the provider base URL must start with https:// or http://".to_owned(),
            ));
        };
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(AerieError::Config(
                "the provider base URL has no host".to_owned(),
            ));
        }
        let (host, port) = split_authority(authority, tls)?;
        Ok(Self {
            host,
            port,
            tls,
            path: path.trim_end_matches('/').to_owned(),
        })
    }

    fn url(&self) -> String {
        self.url_with("chat/completions")
    }

    fn url_with(&self, endpoint: &str) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let default = if self.tls { 443 } else { 80 };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default {
            format!("{scheme}://{host}{}", self.path_with(endpoint))
        } else {
            format!(
                "{scheme}://{host}:{}{}",
                self.port,
                self.path_with(endpoint)
            )
        }
    }

    fn request_path(&self) -> String {
        self.path_with("chat/completions")
    }

    fn path_with(&self, endpoint: &str) -> String {
        format!("{}/{}", self.path, endpoint)
    }

    fn host_header(&self) -> String {
        let default = if self.tls { 443 } else { 80 };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

/// Splits an authority into a host and a port.
fn split_authority(authority: &str, tls: bool) -> Result<(String, u16)> {
    let default = if tls { 443 } else { 80 };
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| {
            AerieError::Config("the provider base URL has an invalid IPv6 host".to_owned())
        })?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            default
        } else if let Some(port) = after.strip_prefix(':') {
            parse_port(port)?
        } else {
            return Err(AerieError::Config(
                "the provider base URL has text after the IPv6 host".to_owned(),
            ));
        };
        return Ok((host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => Ok((host.to_owned(), parse_port(port)?)),
        _ => Ok((authority.to_owned(), default)),
    }
}

fn parse_port(text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| {
        AerieError::Config(format!("the provider base URL has an invalid port: {text}"))
    })
}

/// A stream that is either plain TCP or TLS.
trait IoStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> IoStream for T {}

/// Connects to the endpoint and returns the stream.
async fn connect(endpoint: &Endpoint) -> Result<Box<dyn IoStream>> {
    let tcp = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|e| {
            AerieError::Config(format!(
                "cannot connect to {}:{}: {e}",
                endpoint.host, endpoint.port
            ))
        })?;
    let _ = tcp.set_nodelay(true);
    if !endpoint.tls {
        return Ok(Box::new(tcp));
    }
    let connector = TlsConnector::from(Arc::new(client_config()?));
    let name = ServerName::try_from(endpoint.host.clone()).map_err(|e| {
        AerieError::Config(format!("`{}` is not a server name: {e}", endpoint.host))
    })?;
    let tls = connector
        .connect(name, tcp)
        .await
        .map_err(|e| AerieError::Config(format!("cannot start TLS with {}: {e}", endpoint.host)))?;
    Ok(Box::new(tls))
}

/// Builds the client configuration with the public roots and the ring provider.
fn client_config() -> Result<ClientConfig> {
    // rustls needs one process-wide provider. A second install is not an error:
    // it means that another part of the process already installed one.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Sends one prepared request and returns the raw response.
async fn exchange(
    endpoint: &Endpoint,
    request: &PreparedRequest,
    key: &str,
    path: &str,
) -> Result<Vec<u8>> {
    let mut stream = connect(endpoint).await?;
    let extra: String = request
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nAccept: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        path,
        endpoint.host_header(),
        request.body.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|e| AerieError::Config(format!("cannot send the provider request: {e}")))?;
    stream
        .write_all(request.body.as_bytes())
        .await
        .map_err(|e| AerieError::Config(format!("cannot send the provider body: {e}")))?;
    stream
        .flush()
        .await
        .map_err(|e| AerieError::Config(format!("cannot flush the provider request: {e}")))?;

    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE_BYTES)
        .read_to_end(&mut raw)
        .await
        .map_err(|e| AerieError::Config(format!("cannot read the provider reply: {e}")))?;
    Ok(raw)
}

/// Returns the status, the headers, and the body of a response.
fn split_response(raw: &[u8]) -> Result<(&[u8], &[u8])> {
    if let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
        return Ok((&raw[..index], &raw[index + 4..]));
    }
    if let Some(index) = raw.windows(2).position(|window| window == b"\n\n") {
        return Ok((&raw[..index], &raw[index + 2..]));
    }
    Err(AerieError::Config(
        "the provider response has no header terminator".to_owned(),
    ))
}

/// Reads the usage object, and returns zeros when the provider sends none.
pub fn usage_of(value: &serde_json::Value) -> crate::TokenUsage {
    let Some(usage) = value.get("usage") else {
        return crate::TokenUsage::default();
    };
    crate::TokenUsage {
        input_tokens: usage
            .get("prompt_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        output_tokens: usage
            .get("completion_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    }
}

/// Reads the status and the body of a response and returns the embeddings.
fn decode_embeddings(raw: &[u8], key: &str) -> Result<Vec<Vec<f32>>> {
    let body = decode_body(raw, key)?;
    let value: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| AerieError::Config(format!("the provider response is not JSON: {e}")))?;
    let data = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| AerieError::Config("the provider response has no data array".to_owned()))?;
    data.iter()
        .enumerate()
        .map(|(index, item)| {
            item.get("embedding")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    AerieError::Config(format!(
                        "the provider response has no data[{index}].embedding"
                    ))
                })?
                .iter()
                .map(|value| {
                    value.as_f64().map(|number| number as f32).ok_or_else(|| {
                        AerieError::Config(format!(
                            "the provider response has a non-numeric value in data[{index}]"
                        ))
                    })
                })
                .collect()
        })
        .collect()
}

/// Returns the body of a successful response.
fn decode_body(raw: &[u8], key: &str) -> Result<Vec<u8>> {
    let (head, body) = split_response(raw)?;
    let head = std::str::from_utf8(head).map_err(|_| {
        AerieError::Config("the provider sent response headers that are not UTF-8".to_owned())
    })?;
    let mut lines = head.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| AerieError::Config("the provider sent an empty status line".to_owned()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|text| text.parse::<u16>().ok())
        .ok_or_else(|| {
            AerieError::Config(format!(
                "the provider sent an invalid status line: {status_line}"
            ))
        })?;

    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            if name == "content-length" {
                content_length = value.parse::<usize>().ok();
            }
            if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }

    let body = if chunked {
        decode_chunked(body)?
    } else if let Some(length) = content_length {
        body.get(..length)
            .ok_or_else(|| {
                AerieError::Config(format!(
                    "the provider response is shorter than its content length ({length} bytes)"
                ))
            })?
            .to_vec()
    } else {
        body.to_vec()
    };

    if !(200..300).contains(&status) {
        return Err(AerieError::Config(format!(
            "the provider returned HTTP {status}: {}",
            redact(&provider_message(&body), key)
        )));
    }
    Ok(body)
}

/// Returns the HTTP status a provider answered with, when the error is one this client produced for
/// a non-2xx reply.
///
/// The status is already in the sentence (`the provider returned HTTP 429: …`), and a caller that has
/// to decide whether to move to another key needs the number rather than the sentence. Parsing it
/// here keeps the phrase in one place; the test above pins the shape.
#[must_use]
pub fn http_status(error: &AerieError) -> Option<u16> {
    let text = error.to_string();
    let rest = text.split("the provider returned HTTP ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse::<u16>()
        .ok()
}

/// Replaces the key in a provider text, because a provider may echo it.
fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        return text.to_owned();
    }
    text.replace(key, "Secret(<redacted>)")
}

/// Decodes an HTTP chunked body.
fn decode_chunked(body: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let end = rest
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| {
                AerieError::Config("the provider sent a truncated chunk header".to_owned())
            })?;
        let line = std::str::from_utf8(&rest[..end]).map_err(|_| {
            AerieError::Config("the provider sent a chunk header that is not UTF-8".to_owned())
        })?;
        let size_text = line.split(';').next().unwrap_or(line).trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| {
            AerieError::Config(format!(
                "the provider sent an invalid chunk size: {size_text}"
            ))
        })?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        let chunk = rest
            .get(..size)
            .ok_or_else(|| AerieError::Config("the provider sent a truncated chunk".to_owned()))?;
        out.extend_from_slice(chunk);
        rest = rest
            .get(size..)
            .ok_or_else(|| AerieError::Config("the provider sent a truncated chunk".to_owned()))?;
        rest = rest.strip_prefix(b"\r\n").unwrap_or(rest);
    }
}

/// Returns the provider message from an error body.
fn provider_message(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let message = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| text.trim().to_owned());
    let message = message.trim();
    if message.is_empty() {
        return "no message".to_owned();
    }
    message.chars().take(MAX_PROVIDER_MESSAGE).collect()
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    fn config(base_url: &str) -> Config {
        Config {
            base_url: base_url.to_owned(),
            api_key: SecretKey::new("sk-test-secret"),
            model: "gpt-4o-mini".to_owned(),
            reasoning_effort: None,
            reasoning_dialect: ReasoningDialect::OpenAi,
            tools: Vec::new(),
            headers: Vec::new(),
        }
    }

    #[test]
    fn the_status_of_a_provider_refusal_is_read_from_the_sentence() {
        let refused = AerieError::Config("the provider returned HTTP 429: slow down".to_owned());
        assert_eq!(http_status(&refused), Some(429));
        let unauthorized = AerieError::Config("the provider returned HTTP 401: no".to_owned());
        assert_eq!(http_status(&unauthorized), Some(401));
        // A failure that is not a provider reply has no status, and a caller must not read one.
        assert_eq!(
            http_status(&AerieError::Config("no master key".to_owned())),
            None
        );
    }

    #[test]
    fn an_extra_header_is_carried_and_a_reserved_one_is_refused() {
        let mut with_headers = config("http://127.0.0.1:11434/v1");
        with_headers.headers = vec![("api-key".to_owned(), "second-secret".to_owned())];
        with_headers.validate().unwrap();
        let prepared = prepare(&with_headers, &[user("hello")]).unwrap();
        assert_eq!(
            prepared.headers,
            vec![("api-key".to_owned(), "second-secret".to_owned())]
        );

        // A header the client writes itself is refused rather than duplicated or replaced: the
        // request's framing and its credential are not a configuration form's to redefine.
        let mut reserved = config("http://127.0.0.1:11434/v1");
        reserved.headers = vec![("Authorization".to_owned(), "Bearer other".to_owned())];
        let refused = reserved.validate().unwrap_err();
        assert!(
            refused.to_string().contains("cannot be replaced"),
            "{refused}"
        );

        // A value with a line break would smuggle a second header, and a name with one is not a name.
        let mut injection = config("http://127.0.0.1:11434/v1");
        injection.headers = vec![("x-routing".to_owned(), "a\r\nX-Evil: 1".to_owned())];
        assert!(injection.validate().is_err());
        let mut bad_name = config("http://127.0.0.1:11434/v1");
        bad_name.headers = vec![("bad name".to_owned(), "value".to_owned())];
        assert!(bad_name.validate().is_err());
    }

    /// Reads one response the way the client does, for the tests that check what it refused.
    fn reply(raw: &[u8]) -> Result<(crate::Assistant, crate::TokenUsage)> {
        let body = decode_body(raw, "sk-test-secret")?;
        let value: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| AerieError::Config(format!("the provider response is not JSON: {e}")))?;
        Ok((assistant_in(&value)?, usage_of(&value)))
    }

    fn user(content: &str) -> Message {
        Message::User {
            content: content.to_owned(),
        }
    }

    fn content_length(head: &str) -> usize {
        head.lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0)
    }

    /// Reads one request head and its body from a test server connection.
    async fn read_http_request(stream: &mut TcpStream) -> Vec<u8> {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        loop {
            let read = stream.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the client closed the request before the body");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = std::str::from_utf8(&buffer[..end]).unwrap();
                if buffer.len() >= end + 4 + content_length(head) {
                    return buffer;
                }
            }
        }
    }

    async fn write_response(stream: &mut TcpStream, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    #[test]
    fn the_url_and_body_are_built_from_the_config() {
        let config = config("https://api.example.com/v1/");
        let prepared = prepare(&config, &[user("hi")]).unwrap();
        assert_eq!(prepared.url, "https://api.example.com/v1/chat/completions");
        let body: serde_json::Value = serde_json::from_str(&prepared.body).unwrap();
        assert_eq!(
            body,
            json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hi"}],
            })
        );
    }

    #[test]
    fn the_url_keeps_a_non_default_port() {
        let config = config("http://127.0.0.1:11434/v1");
        let prepared = prepare(&config, &[]).unwrap();
        assert_eq!(prepared.url, "http://127.0.0.1:11434/v1/chat/completions");
    }

    #[test]
    fn debug_of_the_config_redacts_the_key() {
        let config = config("https://api.example.com/v1");
        let text = format!("{config:?}");
        assert!(!text.contains("sk-test-secret"));
        assert!(text.contains("Secret(<redacted>)"));
        assert_eq!(format!("{:?}", config.api_key), "Secret(<redacted>)");
    }

    #[test]
    fn a_loopback_provider_may_have_no_key_and_a_remote_one_may_not() {
        // A local server that authenticates nothing is a real deployment, and the transport is
        // what makes it safe: the request never leaves the machine, so there is nothing for a key
        // to protect. A remote server with no key is a stranger spending on an open endpoint.
        for base_url in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://[::1]:11434/v1",
        ] {
            let config = Config {
                base_url: base_url.to_owned(),
                api_key: SecretKey::new(String::new()),
                model: "llama3".to_owned(),
                reasoning_effort: None,
                reasoning_dialect: ReasoningDialect::OpenAi,
                tools: Vec::new(),
                headers: Vec::new(),
            };
            config
                .validate()
                .unwrap_or_else(|error| panic!("{base_url} was refused: {error}"));
        }
        let remote = Config {
            base_url: "https://api.example.test/v1".to_owned(),
            api_key: SecretKey::new(String::new()),
            model: "a-model".to_owned(),
            reasoning_effort: None,
            reasoning_dialect: ReasoningDialect::OpenAi,
            tools: Vec::new(),
            headers: Vec::new(),
        };
        let refused = remote.validate().unwrap_err();
        assert!(refused.to_string().contains("needs a key"), "{refused}");
    }

    #[test]
    fn the_catalogue_is_sent_in_the_provider_dialect_and_a_turn_can_ask_for_a_tool() {
        // The provider's JSON is not our enum: an assistant's calls are
        // `[{id, type, function:{name, arguments}}]` and its content is null beside them, and a tool
        // result is a message of its own. This is the one place that speaks that dialect.
        let mut config = config("https://api.example.test/v1");
        config.tools = vec![crate::ToolSpec {
            name: "read_file".to_owned(),
            description: "Read one text file.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
            }),
        }];
        let messages = [
            user("what is in main.rs?"),
            Message::Assistant {
                content: String::new(),
                tool_calls: vec![crate::ToolCall {
                    id: "call-1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: r#"{"path":"src/main.rs"}"#.to_owned(),
                }],
            },
            Message::Tool {
                tool_call_id: "call-1".to_owned(),
                content: "fn main() {}".to_owned(),
            },
        ];
        let prepared = prepare(&config, &messages).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.body).unwrap();
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");
        assert_eq!(
            body["tools"][0]["function"]["parameters"]["required"][0],
            "path"
        );
        let assistant = &body["messages"][1];
        assert_eq!(assistant["tool_calls"][0]["id"], "call-1");
        assert_eq!(assistant["tool_calls"][0]["function"]["name"], "read_file");
        assert!(assistant["content"].is_null(), "a silent call has no text");
        let tool = &body["messages"][2];
        assert_eq!(tool["role"], "tool");
        assert_eq!(tool["tool_call_id"], "call-1");
    }

    #[test]
    fn a_request_with_no_tools_is_the_same_request_it_always_was() {
        let prepared = prepare(&config("https://api.example.test/v1"), &[user("hi")]).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.body).unwrap();
        assert!(body.get("tools").is_none(), "{body}");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn a_reasoning_effort_is_sent_in_each_dialect_and_omitted_when_it_is_empty() {
        // OpenAI and the services that follow it read a top-level key.
        let mut openai = config("https://api.example.test/v1");
        openai.reasoning_effort = Some("high".to_owned());
        let body = body_of(&openai);
        assert_eq!(body["reasoning_effort"], "high", "{body}");
        assert!(body.get("reasoning").is_none(), "{body}");

        // OpenRouter's documented unified shape puts the level inside a `reasoning` object.
        let mut openrouter = config("https://api.example.test/v1");
        openrouter.reasoning_effort = Some("high".to_owned());
        openrouter.reasoning_dialect = ReasoningDialect::OpenRouter;
        let body = body_of(&openrouter);
        assert_eq!(body["reasoning"], json!({ "effort": "high" }), "{body}");
        assert!(body.get("reasoning_effort").is_none(), "{body}");

        // A strict compatible endpoint that does not know the field gets neither key.
        let mut omitted = config("https://api.example.test/v1");
        omitted.reasoning_effort = Some("high".to_owned());
        omitted.reasoning_dialect = ReasoningDialect::Omitted;
        let body = body_of(&omitted);
        assert!(body.get("reasoning_effort").is_none(), "{body}");
        assert!(body.get("reasoning").is_none(), "{body}");

        // An empty value is the provider's default, and the key is absent rather than empty in every
        // dialect: a provider that reads `""` as a level would refuse or clamp a request that said
        // nothing.
        for dialect in [
            ReasoningDialect::OpenAi,
            ReasoningDialect::OpenRouter,
            ReasoningDialect::Omitted,
        ] {
            for empty in [Some(String::new()), Some("   ".to_owned()), None] {
                let mut config = config("https://api.example.test/v1");
                config.reasoning_effort = empty;
                config.reasoning_dialect = dialect;
                let body = body_of(&config);
                assert!(body.get("reasoning_effort").is_none(), "{dialect}: {body}");
                assert!(body.get("reasoning").is_none(), "{dialect}: {body}");
            }
        }
    }

    fn body_of(config: &Config) -> serde_json::Value {
        let prepared = prepare(config, &[user("hi")]).unwrap();
        serde_json::from_str(&prepared.body).unwrap()
    }

    #[test]
    fn a_reply_that_asks_for_a_tool_is_read_as_a_call() {
        let value = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call-2",
                        "type": "function",
                        "function": {
                            "name": "run",
                            "arguments": "{\"argv\":[\"cargo\",\"test\"]}"
                        }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 4 }
        });
        let assistant = assistant_in(&value).unwrap();
        assert!(assistant.content.is_empty());
        assert_eq!(assistant.tool_calls.len(), 1);
        assert_eq!(assistant.tool_calls[0].name, "run");
        assert_eq!(
            assistant.tool_calls[0].arguments, r#"{"argv":["cargo","test"]}"#,
            "the arguments arrive as the text the caller validates"
        );
        // An object where the provider should have sent text is encoded back to text, so a caller
        // always sees one shape.
        let object = json!({
            "choices": [{ "message": { "content": "ok", "tool_calls": [{
                "id": "call-3",
                "function": { "name": "run", "arguments": { "argv": ["ls"] } }
            }]}}]
        });
        let assistant = assistant_in(&object).unwrap();
        assert_eq!(assistant.content, "ok");
        assert_eq!(assistant.tool_calls[0].arguments, r#"{"argv":["ls"]}"#);
    }

    #[test]
    fn a_plaintext_remote_base_url_is_refused() {
        let config = config("http://api.example.com/v1");
        let error = prepare(&config, &[user("hi")]).unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        assert!(!error.to_string().contains("sk-test-secret"));
    }

    #[test]
    fn a_plaintext_loopback_base_url_is_allowed() {
        assert!(prepare(&config("http://127.0.0.1:11434/v1"), &[]).is_ok());
        assert!(prepare(&config("http://localhost:11434/v1"), &[]).is_ok());
    }

    #[test]
    fn a_non_2xx_status_carries_the_provider_message() {
        let raw = b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\r\n\
                    {\"error\":{\"message\":\"invalid api key\"}}";
        let error = reply(raw).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("401"));
        assert!(text.contains("invalid api key"));
        assert!(!text.contains("sk-test-secret"));
    }

    #[test]
    fn a_provider_that_echoes_the_key_does_not_leak_it() {
        let raw = b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\r\n\
                    {\"error\":{\"message\":\"bad key sk-test-secret\"}}";
        let error = reply(raw).unwrap_err();
        let text = error.to_string();
        assert!(!text.contains("sk-test-secret"));
        assert!(text.contains("Secret(<redacted>)"));
    }

    #[test]
    fn a_reply_is_read_from_the_first_choice() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 45\r\n\r\n\
                    {\"choices\":[{\"message\":{\"content\":\"hello\"}}]}";
        assert_eq!(reply(raw).unwrap().0.content, "hello");
    }

    #[test]
    fn a_chunked_reply_is_decoded() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                    5\r\n{\"cho\r\n25\r\nices\":[{\"message\":{\"content\":\"hi\"}}]}\r\n0\r\n\r\n";
        assert_eq!(reply(raw).unwrap().0.content, "hi");
    }

    #[tokio::test]
    async fn complete_reaches_a_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            let text = String::from_utf8(request).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            assert!(
                head.starts_with("POST /chat/completions HTTP/1.1\r\n"),
                "the request line is wrong: {head}"
            );
            assert!(
                head.contains("Authorization: Bearer sk-test-secret"),
                "the request has no bearer header: {head}"
            );
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["model"].as_str(), Some("gpt-4o-mini"));
            assert_eq!(body["messages"], json!([{"role": "user", "content": "hi"}]));
            write_response(
                &mut stream,
                "200 OK",
                r#"{"choices":[{"message":{"role":"assistant","content":"hello from the server"}}]}"#,
            )
            .await;
        });

        let config = config(&format!("http://{address}"));
        let reply = complete(&config, &[user("hi")]).await.unwrap();
        assert_eq!(reply, "hello from the server");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn embed_reaches_a_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            let text = String::from_utf8(request).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            assert!(
                head.starts_with("POST /v1/embeddings HTTP/1.1\r\n"),
                "the request line is wrong: {head}"
            );
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["model"].as_str(), Some("gpt-4o-mini"));
            assert_eq!(body["input"], json!(["one", "two"]));
            write_response(
                &mut stream,
                "200 OK",
                r#"{"object":"list","data":[{"object":"embedding","index":0,"embedding":[0.5,0.25]},{"object":"embedding","index":1,"embedding":[1.0]}],"model":"gpt-4o-mini","usage":{"prompt_tokens":0,"total_tokens":0}}"#,
            )
            .await;
        });

        let config = config(&format!("http://{address}/v1"));
        let vectors = embed(&config, &["one".to_owned(), "two".to_owned()])
            .await
            .unwrap();
        assert_eq!(vectors, vec![vec![0.5, 0.25], vec![1.0]]);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_500_response_is_a_config_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            assert!(!request.is_empty());
            write_response(
                &mut stream,
                "500 Internal Server Error",
                r#"{"error":{"message":"the upstream failed with sk-test-secret"}}"#,
            )
            .await;
        });

        let config = config(&format!("http://{address}"));
        let error = complete(&config, &[user("hi")]).await.unwrap_err();
        assert!(matches!(error, AerieError::Config(_)));
        let text = error.to_string();
        assert!(
            text.contains("500"),
            "the error does not name the status: {text}"
        );
        assert!(
            !text.contains("sk-test-secret"),
            "the error leaks the key: {text}"
        );
        server.await.unwrap();
    }

    #[test]
    fn a_streaming_prepare_asks_for_a_stream_and_keeps_the_same_request() {
        let config = config("https://api.example.test/v1");
        let plain: serde_json::Value =
            serde_json::from_str(&prepare(&config, &[user("hi")]).unwrap().body).unwrap();
        assert!(plain.get("stream").is_none(), "{plain}");
        let streaming: serde_json::Value =
            serde_json::from_str(&prepare_streaming(&config, &[user("hi")]).unwrap().body).unwrap();
        assert_eq!(streaming["stream"], true, "{streaming}");
        assert_eq!(streaming["model"], "gpt-4o-mini");
        assert_eq!(streaming["messages"][0]["content"], "hi");
    }

    #[test]
    fn an_sse_parser_accumulates_split_content_tool_calls_and_usage() {
        let mut parser = SseParser::default();
        let mut accumulator = StreamAccumulator::default();
        let mut deltas = Vec::new();
        let mut on_delta = |delta: &str| deltas.push(delta.to_owned());
        let events = [
            json!({"choices":[{"delta":{"content":"Hel"}}]}).to_string(),
            json!({"choices":[{"delta":{"content":"lo"}}]}).to_string(),
            json!({"choices":[{"delta":{"tool_calls":[
                {"index":0,"id":"call-1","function":{"name":"read_file","arguments":"{\"path\":"}}
            ]}}]})
            .to_string(),
            json!({"choices":[{"delta":{"tool_calls":[
                {"index":0,"function":{"arguments":"\"notes.txt\"}"}}
            ]}}]})
            .to_string(),
            json!({"choices":[{"delta":{"tool_calls":[
                {"index":1,"id":"call-2","function":{"name":"list_files","arguments":"{}"}}
            ]}}]})
            .to_string(),
            json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":7}}).to_string(),
        ];
        let mut stream = String::new();
        stream.push_str(": keep-alive\r\n\r\n");
        for event in &events {
            stream.push_str(&format!("data: {event}\r\n\r\n"));
        }
        stream.push_str("data: [DONE]\r\n\r\n");
        // Feed in awkward byte splits across lines and events.
        for piece in stream.as_bytes().chunks(7) {
            parser.feed(piece, &mut accumulator, &mut on_delta).unwrap();
        }
        parser.finish(&mut accumulator, &mut on_delta).unwrap();

        assert_eq!(deltas, ["Hel", "lo"]);
        assert!(accumulator.done);
        let (assistant, usage) = accumulator.into_parts();
        assert_eq!(assistant.content, "Hello");
        assert_eq!(assistant.tool_calls.len(), 2);
        assert_eq!(assistant.tool_calls[0].id, "call-1");
        assert_eq!(assistant.tool_calls[0].name, "read_file");
        assert_eq!(assistant.tool_calls[0].arguments, r#"{"path":"notes.txt"}"#);
        assert_eq!(assistant.tool_calls[1].id, "call-2");
        assert_eq!(assistant.tool_calls[1].name, "list_files");
        assert_eq!(usage.input_tokens, 5);
        assert_eq!(usage.output_tokens, 7);
    }

    async fn write_chunk(stream: &mut TcpStream, text: &str) {
        let frame = format!("{:x}\r\n{text}\r\n", text.len());
        stream.write_all(frame.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
    }

    #[tokio::test]
    async fn a_chunked_sse_stream_emits_deltas_before_the_rest_arrives() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let first_seen = Arc::new(tokio::sync::Notify::new());
        let first_seen_server = Arc::clone(&first_seen);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            let text = String::from_utf8(request).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            assert!(head.contains("Accept: text/event-stream"), "{head}");
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["stream"], true, "{body}");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let first = format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"content":"first"}}]})
            );
            write_chunk(&mut stream, &first).await;
            // The server waits for the client's callback before sending the rest: a client that
            // buffered the whole body would time out here.
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                first_seen_server.notified(),
            )
            .await
            .expect("the first delta was not emitted before the stream completed");
            let second = format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"content":" second"}}]})
            );
            write_chunk(&mut stream, &second).await;
            write_chunk(
                &mut stream,
                &format!("data: {}\n\n", json!({"choices":[{"delta":{"tool_calls":[
                    {"index":0,"id":"call-1","function":{"name":"read_file","arguments":"{\"path\":"}}
                ]}}]})),
            )
            .await;
            write_chunk(
                &mut stream,
                &format!(
                    "data: {}\n\n",
                    json!({"choices":[{"delta":{"tool_calls":[
                        {"index":0,"function":{"arguments":"\"notes.txt\"}"}}
                    ]}}]})
                ),
            )
            .await;
            write_chunk(
                &mut stream,
                &format!(
                    "data: {}\n\n",
                    json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}})
                ),
            )
            .await;
            write_chunk(&mut stream, "data: [DONE]\n\n").await;
            stream.write_all(b"0\r\n\r\n").await.unwrap();
            stream.flush().await.unwrap();
        });

        let config = config(&format!("http://{address}"));
        let mut deltas = Vec::new();
        let (assistant, usage) =
            complete_streaming_with_tool_calls(&config, &[user("hi")], |delta| {
                deltas.push(delta.to_owned());
                first_seen.notify_one();
            })
            .await
            .unwrap();
        assert_eq!(deltas, ["first", " second"]);
        assert_eq!(assistant.content, "first second");
        assert_eq!(assistant.tool_calls.len(), 1);
        assert_eq!(assistant.tool_calls[0].id, "call-1");
        assert_eq!(assistant.tool_calls[0].name, "read_file");
        assert_eq!(assistant.tool_calls[0].arguments, r#"{"path":"notes.txt"}"#);
        assert_eq!(usage.input_tokens, 3);
        assert_eq!(usage.output_tokens, 4);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_plain_json_reply_to_a_streaming_request_falls_back_without_deltas() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            let text = String::from_utf8(request).unwrap();
            let (_, body) = text.split_once("\r\n\r\n").unwrap();
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["stream"], true, "{body}");
            write_response(
                &mut stream,
                "200 OK",
                r#"{"choices":[{"message":{"role":"assistant","content":"plain reply","tool_calls":[{"id":"call-9","function":{"name":"run","arguments":"{}"}}]}}],"usage":{"prompt_tokens":2,"completion_tokens":6}}"#,
            )
            .await;
        });

        let config = config(&format!("http://{address}"));
        let mut deltas = Vec::new();
        let (assistant, usage) =
            complete_streaming_with_tool_calls(&config, &[user("hi")], |delta| {
                deltas.push(delta.to_owned())
            })
            .await
            .unwrap();
        assert!(
            deltas.is_empty(),
            "a plain JSON reply invented deltas: {deltas:?}"
        );
        assert_eq!(assistant.content, "plain reply");
        assert_eq!(assistant.tool_calls.len(), 1);
        assert_eq!(assistant.tool_calls[0].name, "run");
        assert_eq!(usage.input_tokens, 2);
        assert_eq!(usage.output_tokens, 6);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_streaming_provider_error_is_redacted_and_keeps_the_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await;
            let text = String::from_utf8(request).unwrap();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            assert!(head.contains("Accept: text/event-stream"), "{head}");
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["stream"], true, "{body}");
            write_response(
                &mut stream,
                "401 Unauthorized",
                r#"{"error":{"message":"bad key sk-test-secret"}}"#,
            )
            .await;
        });

        let config = config(&format!("http://{address}"));
        let error = complete_streaming_with_tool_calls(&config, &[user("hi")], |_| {})
            .await
            .unwrap_err();
        assert_eq!(http_status(&error), Some(401));
        let text = error.to_string();
        assert!(
            !text.contains("sk-test-secret"),
            "the error leaks the key: {text}"
        );
        assert!(text.contains("Secret(<redacted>)"), "{text}");
        server.await.unwrap();
    }
}
