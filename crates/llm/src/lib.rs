//! Provider-neutral OpenAI-compatible model client.
//!
//! The crate holds the data types, the cost math, and the HTTP client. The hub
//! calls the client through its broker, so one provider instance paces its
//! calls.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod client;

use serde::{Deserialize, Serialize};

pub use client::{
    Config, PreparedRequest, ReasoningDialect, SecretKey, complete, complete_streaming,
    complete_streaming_with_tool_calls, complete_with_tool_calls, complete_with_usage, embed,
    http_status, prepare, prepare_embeddings, prepare_streaming,
};

/// Returns true when a URL uses TLS or a loopback address.
///
/// A provider call carries the conversation and the key, so a plaintext
/// remote URL is refused.
#[must_use]
pub fn is_transport_safe_url(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
        || url.starts_with("http://[::1]")
}

/// True when the URL is a loopback endpoint, which is where a key may be absent.
///
/// The transport rule in [`is_transport_safe_url`] already allows plaintext only on loopback, so
/// this is the same set of addresses read for a different question: "does this request leave the
/// machine". A provider that never leaves the machine has nothing for a key to protect.
#[must_use]
pub fn is_loopback_url(url: &str) -> bool {
    !url.starts_with("https://")
        && (url.starts_with("http://127.0.0.1")
            || url.starts_with("http://localhost")
            || url.starts_with("http://[::1]"))
}

/// The interface that a provider client implements.
///
/// Phase 3 adds the HTTP client. A test uses a scripted implementation of this
/// trait, so the orchestrator can be tested without a network.
pub trait ModelProvider {
    /// Sends one chat request and returns one response.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] or a provider error. The
    /// caller fails closed.
    fn complete(
        &self,
        request: ChatRequest,
    ) -> impl std::future::Future<Output = aerie_core::Result<ChatResponse>> + Send;
}

/// A kind of OpenAI-compatible provider.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// A hosted provider with an API key.
    Hosted,
    /// A local runtime such as Ollama. No key is needed.
    Local,
}

/// One registered provider.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// The display name.
    pub name: String,
    /// The kind.
    pub kind: ProviderKind,
    /// The base URL, for example `https://api.example.com/v1`.
    pub base_url: String,
    /// The request timeout in milliseconds.
    pub timeout_ms: u64,
}

impl ProviderConfig {
    /// Returns true when the base URL uses TLS or a loopback address.
    ///
    /// A provider call carries the conversation and the key, so a plaintext
    /// remote URL is refused.
    #[must_use]
    pub fn is_transport_safe(&self) -> bool {
        is_transport_safe_url(&self.base_url)
    }
}

/// Token usage for one call.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TokenUsage {
    /// Input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
}

/// Prices in US dollars for one million tokens.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    /// Input price.
    pub input_per_million: f64,
    /// Output price.
    pub output_per_million: f64,
    /// A discount in percent, for example `50.0` for half price.
    pub discount_percent: f64,
}

impl Pricing {
    /// Returns the cost of a call in US dollars.
    ///
    /// A local model has a zero price, so the result is zero.
    #[must_use]
    pub fn cost_usd(&self, usage: TokenUsage) -> f64 {
        let million = 1_000_000.0;
        let base = (usage.input_tokens as f64 / million) * self.input_per_million
            + (usage.output_tokens as f64 / million) * self.output_per_million;
        let factor = (100.0 - self.discount_percent.clamp(0.0, 100.0)) / 100.0;
        base * factor
    }
}

/// One tool a model may call, as it is offered to the provider.
///
/// `parameters` is a JSON Schema object. It is passed through rather than modelled: a schema is the
/// provider's dialect, and a struct of our own would drop the keywords a model actually reads.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ToolSpec {
    /// The name the model calls.
    pub name: String,
    /// What it does, in the sentence the model reads when deciding.
    pub description: String,
    /// The JSON Schema of its arguments.
    pub parameters: serde_json::Value,
}

/// What a model answered: its text, and the calls it asked for.
///
/// `content` may be empty when there are calls, which is the normal shape of a tool-using turn: the
/// model says nothing and asks for something.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Assistant {
    /// The text, which may be empty.
    pub content: String,
    /// The calls it asked for, in the order it asked.
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
}

/// One tool call from a model.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    /// The provider identifier for the call.
    pub id: String,
    /// The tool name.
    pub name: String,
    /// The arguments as JSON text. The caller validates them.
    pub arguments: String,
}

/// One message in a chat request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum ChatMessage {
    /// A system instruction.
    System {
        /// The text.
        content: String,
    },
    /// A user message.
    User {
        /// The text.
        content: String,
    },
    /// An assistant message, with optional tool calls.
    Assistant {
        /// The text, which may be empty.
        content: String,
        /// The tool calls.
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
    },
    /// A tool result.
    Tool {
        /// The call identifier.
        tool_call_id: String,
        /// The result text.
        content: String,
    },
}

/// One message in an OpenAI-compatible request.
pub type Message = ChatMessage;

/// A chat request.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatRequest {
    /// The model identifier.
    pub model: String,
    /// The messages.
    pub messages: Vec<ChatMessage>,
    /// The tool names that the model may call.
    #[serde(default)]
    pub tools: Vec<String>,
    /// The maximum output tokens.
    pub max_tokens: Option<u32>,
    /// The sampling temperature.
    pub temperature: Option<f32>,
}

/// A chat response.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatResponse {
    /// The assistant message.
    pub message: ChatMessage,
    /// The usage.
    pub usage: TokenUsage,
    /// The model that answered. A router can return another model.
    pub model: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_math_is_linear() {
        let pricing = Pricing {
            input_per_million: 3.0,
            output_per_million: 15.0,
            discount_percent: 0.0,
        };
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
        };
        assert!((pricing.cost_usd(usage) - 18.0).abs() < f64::EPSILON);
    }

    #[test]
    fn discount_applies_to_both_sides() {
        let pricing = Pricing {
            input_per_million: 3.0,
            output_per_million: 15.0,
            discount_percent: 50.0,
        };
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 0,
        };
        assert!((pricing.cost_usd(usage) - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn a_local_model_costs_nothing() {
        assert!((Pricing::default().cost_usd(TokenUsage::default())).abs() < f64::EPSILON);
    }

    #[test]
    fn plaintext_remote_url_is_refused() {
        let config = |base_url: &str| ProviderConfig {
            name: "p".to_owned(),
            kind: ProviderKind::Hosted,
            base_url: base_url.to_owned(),
            timeout_ms: 1,
        };
        assert!(config("https://api.example.com/v1").is_transport_safe());
        assert!(config("http://127.0.0.1:11434/v1").is_transport_safe());
        assert!(!config("http://api.example.com/v1").is_transport_safe());
    }

    #[test]
    fn messages_are_tagged_by_role() {
        let message = ChatMessage::User {
            content: "hi".to_owned(),
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(json, r#"{"role":"user","content":"hi"}"#);
    }
}
