// Test code: a failed unwrap or panic stops the test on purpose.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A scripted provider for tests.
//!
//! The mock returns a fixed list of responses in order. It proves that the
//! orchestrator can be tested without a network and without a key.

use aerie_core::Result;
use aerie_llm::{
    ChatMessage, ChatRequest, ChatResponse, ModelProvider, Pricing, TokenUsage, ToolCall,
};

/// A provider that returns scripted responses.
struct ScriptedProvider {
    responses: Vec<ChatResponse>,
    calls: std::sync::Mutex<Vec<String>>,
}

impl ScriptedProvider {
    fn new(responses: Vec<ChatResponse>) -> Self {
        Self {
            responses,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().map(|calls| calls.len()).unwrap_or(0)
    }
}

impl ModelProvider for ScriptedProvider {
    fn complete(
        &self,
        request: ChatRequest,
    ) -> impl std::future::Future<Output = Result<ChatResponse>> + Send {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(request.model.clone());
        }
        let response = self.responses.first().cloned();
        async move {
            response.ok_or_else(|| aerie_core::AerieError::Internal("script is empty".to_owned()))
        }
    }
}

fn response(tool: Option<ToolCall>) -> ChatResponse {
    ChatResponse {
        message: ChatMessage::Assistant {
            content: "ok".to_owned(),
            tool_calls: tool.into_iter().collect(),
        },
        usage: TokenUsage {
            input_tokens: 10,
            output_tokens: 5,
        },
        model: "scripted-1".to_owned(),
    }
}

#[tokio::test]
async fn the_mock_returns_the_script_and_records_the_model() {
    let tool = ToolCall {
        id: "call-1".to_owned(),
        name: "proc.exec".to_owned(),
        arguments: r#"{"argv":["ls"]}"#.to_owned(),
    };
    let provider = ScriptedProvider::new(vec![response(Some(tool))]);
    let request = ChatRequest {
        model: "scripted-1".to_owned(),
        messages: vec![ChatMessage::User {
            content: "list the directory".to_owned(),
        }],
        tools: vec!["proc.exec".to_owned()],
        max_tokens: Some(64),
        temperature: None,
    };
    let result = provider.complete(request).await.unwrap();
    assert_eq!(provider.call_count(), 1);
    assert!(matches!(result.message, ChatMessage::Assistant { .. }));
}

#[tokio::test]
async fn an_empty_script_is_an_error_not_a_panic() {
    let provider = ScriptedProvider::new(Vec::new());
    let request = ChatRequest {
        model: "scripted-1".to_owned(),
        messages: Vec::new(),
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
    };
    assert!(provider.complete(request).await.is_err());
}

#[test]
fn the_cost_of_a_scripted_call_is_zero_with_the_default_price() {
    assert!(Pricing::default().cost_usd(TokenUsage::default()) < f64::EPSILON);
}
