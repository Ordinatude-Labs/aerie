//! One chat turn.
//!
//! A turn resolves the conversation, stores the question, calls the provider,
//! and stores the reply. The question is stored before the call, so a provider
//! failure does not lose it.

use aerie_core::{AerieError, Result};
use aerie_llm::Message;
use aerie_store::{append_audit, conversations};
use serde_json::json;
use sqlx::SqlitePool;

/// The most recent messages that one call sends as context.
pub const HISTORY_LIMIT: i64 = 40;

/// The longest title that a new conversation takes from its first prompt.
const TITLE_LIMIT: usize = 80;

/// The state that one chat turn needs.
#[derive(Debug)]
pub struct Context<'a> {
    /// The provider call path.
    pub provider: &'a crate::provider::Context<'a>,
    /// The store pool.
    pub pool: &'a SqlitePool,
    /// The owner of the conversation.
    pub owner_user_id: &'a str,
}

/// Resolves a conversation for an owner, or creates one from the prompt.
///
/// Without an identifier, the prompt becomes the title of a new conversation.
/// With an identifier, the conversation must belong to the owner.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the conversation does not exist or
/// belongs to another owner, and [`AerieError::Storage`] when a query fails.
pub async fn resolve(
    pool: &SqlitePool,
    owner_user_id: &str,
    conversation: Option<&str>,
    prompt: &str,
) -> Result<String> {
    let Some(id) = conversation else {
        return conversations::create(pool, owner_user_id, &title_for(prompt)).await;
    };
    let owner: Option<String> =
        sqlx::query_scalar("SELECT owner_user_id FROM conversations WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    match owner {
        Some(owner) if owner == owner_user_id => Ok(id.to_owned()),
        _ => Err(AerieError::NotFound(format!("conversation {id}"))),
    }
}

/// Runs one chat turn and returns the reply.
///
/// The user message is stored before the provider call. A provider failure
/// therefore leaves the question in the conversation and returns the error, so
/// a retry does not lose the question.
///
/// # Errors
///
/// Returns an error from [`resolve`], from the store, or from the provider
/// call.
pub async fn ask(
    context: &Context<'_>,
    conversation: Option<String>,
    prompt: String,
) -> Result<String> {
    let conversation_id = resolve(
        context.pool,
        context.owner_user_id,
        conversation.as_deref(),
        &prompt,
    )
    .await?;
    let history = conversations::history(context.pool, &conversation_id, HISTORY_LIMIT).await?;
    // The token count is zero because the client does not report usage yet.
    conversations::append(context.pool, &conversation_id, "user", &prompt, 0).await?;

    let mut messages = Vec::with_capacity(history.len() + 1);
    for (role, content) in history {
        messages.push(message(&role, content)?);
    }
    messages.push(Message::User {
        content: prompt.clone(),
    });

    // The question stays stored when the provider fails, so the caller can
    // retry the same turn.
    let reply = crate::provider::call(context.provider, &messages).await?;
    conversations::append(context.pool, &conversation_id, "assistant", &reply, 0).await?;
    append_audit(
        context.pool,
        Some(context.owner_user_id),
        None,
        "chat.turn",
        &json!({
            "conversation_id": conversation_id,
            "prompt_len": prompt.chars().count(),
            "reply_len": reply.chars().count(),
        }),
    )
    .await?;
    Ok(reply)
}

/// Returns the title of a conversation that starts with this prompt.
fn title_for(prompt: &str) -> String {
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = flat.chars().take(TITLE_LIMIT).collect();
    if title.is_empty() {
        "Untitled".to_owned()
    } else {
        title
    }
}

/// Converts one stored message to a provider message.
fn message(role: &str, content: String) -> Result<Message> {
    match role {
        "user" => Ok(Message::User { content }),
        "assistant" => Ok(Message::Assistant {
            content,
            tool_calls: Vec::new(),
        }),
        other => Err(AerieError::Internal(format!(
            "stored message role: {other}"
        ))),
    }
}
