//! Conversations and their messages.
//!
//! A conversation belongs to one owner. A message is one turn in that
//! conversation: a user question or an assistant reply.
//!
//! A history query reads the newest rows first and then reverses them, so a
//! caller that wants the last few turns pays for those rows only.

use aerie_core::{AerieError, ConversationId, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// Creates a conversation for an owner and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the title is empty and
/// [`AerieError::Storage`] when the insert fails, for example when the owner
/// does not exist.
pub async fn create(pool: &SqlitePool, owner_user_id: &str, title: &str) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AerieError::Invalid(
            "the conversation title is empty".to_owned(),
        ));
    }
    let id = ConversationId::new().to_string();
    sqlx::query(
        "INSERT INTO conversations (id, owner_user_id, title, created_at) VALUES ($1, $2, $3, $4)",
    )
    .bind(&id)
    .bind(owner_user_id)
    .bind(title)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// Appends one message to a conversation.
///
/// The role must be `user` or `assistant`. The token count is zero when the
/// provider does not report usage.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for any other role and
/// [`AerieError::Storage`] when the insert fails, for example when the
/// conversation does not exist.
pub async fn append(
    pool: &SqlitePool,
    conversation_id: &str,
    role: &str,
    content: &str,
    tokens: i64,
) -> Result<()> {
    if role != "user" && role != "assistant" {
        return Err(AerieError::Invalid(format!(
            "a message role is user or assistant, not {role:?}"
        )));
    }
    sqlx::query(
        "INSERT INTO messages (conversation_id, role, content, tokens, created_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(conversation_id)
    .bind(role)
    .bind(content)
    .bind(tokens)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the last `limit` messages of a conversation, oldest first.
///
/// The query takes the most recent rows and the result is reversed, so the
/// caller gets the turns in the order that they happened. A limit of zero
/// returns no rows.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn history(
    pool: &SqlitePool,
    conversation_id: &str,
    limit: i64,
) -> Result<Vec<(String, String)>> {
    let limit = limit.max(0);
    let rows = sqlx::query(
        "SELECT role, content FROM ( \
             SELECT id, role, content, created_at FROM messages \
             WHERE conversation_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2 \
         ) ORDER BY created_at ASC, id ASC",
    )
    .bind(conversation_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut history = Vec::with_capacity(rows.len());
    for row in rows {
        history.push((row.try_get("role")?, row.try_get("content")?));
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store_with_owner() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = "owner-1";
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, created_at) \
             VALUES ($1, 'owner', 'x', 'owner', 0)",
        )
        .bind(owner)
        .execute(store.pool())
        .await
        .unwrap();
        (store, owner.to_owned())
    }

    #[tokio::test]
    async fn a_conversation_is_created_for_an_owner() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "First chat").await.unwrap();
        assert!(!id.is_empty());
        let title: String = sqlx::query_scalar("SELECT title FROM conversations WHERE id = $1")
            .bind(&id)
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(title, "First chat");
    }

    #[tokio::test]
    async fn an_empty_title_is_refused() {
        let (store, owner) = store_with_owner().await;
        assert!(create(store.pool(), &owner, "   ").await.is_err());
    }

    #[tokio::test]
    async fn messages_are_appended_in_order() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        append(store.pool(), &id, "user", "hello", 1).await.unwrap();
        append(store.pool(), &id, "assistant", "hi", 2)
            .await
            .unwrap();
        assert_eq!(
            history(store.pool(), &id, 10).await.unwrap(),
            vec![
                ("user".to_owned(), "hello".to_owned()),
                ("assistant".to_owned(), "hi".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn a_history_limit_keeps_the_newest_rows() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        for (role, text) in [
            ("user", "one"),
            ("assistant", "two"),
            ("user", "three"),
            ("assistant", "four"),
        ] {
            append(store.pool(), &id, role, text, 0).await.unwrap();
        }
        assert_eq!(
            history(store.pool(), &id, 2).await.unwrap(),
            vec![
                ("user".to_owned(), "three".to_owned()),
                ("assistant".to_owned(), "four".to_owned()),
            ]
        );
        assert!(history(store.pool(), &id, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_role_is_refused() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        assert!(append(store.pool(), &id, "system", "x", 0).await.is_err());
    }
}
