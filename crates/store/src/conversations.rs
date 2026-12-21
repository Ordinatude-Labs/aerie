//! Conversations and their messages.
//!
//! A conversation belongs to one owner. A message is one turn in that
//! conversation: a user question or an assistant reply.
//!
//! A history query reads the newest rows first and then reverses them, so a
//! caller that wants the last few turns pays for those rows only.
//!
//! The window needs a little more than the chat path: a bounded list of the
//! owner's conversations, one conversation by identifier, its messages, and a
//! title update. Every read that names a conversation takes the owner as well,
//! so a route cannot reach another owner's row by guessing an identifier.

use aerie_core::{AerieError, ConversationId, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One conversation as a list draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Summary {
    /// The conversation identifier.
    pub id: String,
    /// The stored title, including whatever prefix the caller put there.
    pub title: String,
    /// When the conversation was created, in Unix seconds.
    pub created_at: i64,
    /// The newest message's time, or the creation time when there is none.
    pub updated_at: i64,
    /// How many messages the conversation holds.
    pub message_count: i64,
}

/// One stored message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    /// What was said.
    pub content: String,
    /// When it was stored, in Unix seconds.
    pub created_at: i64,
    /// The bot that answered, or empty for a row stored before sender metadata existed.
    pub sender: String,
    /// The mailbox thread this turn belongs to, or empty when it has none.
    pub thread_id: String,
}

/// Creates a conversation for an owner and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the title is empty and
/// [`AerieError::Storage`] when the insert fails, for example when the owner
/// does not exist.
pub async fn create(pool: &AnyPool, owner_user_id: &str, title: &str) -> Result<String> {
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
    pool: &AnyPool,
    conversation_id: &str,
    role: &str,
    content: &str,
    tokens: i64,
) -> Result<()> {
    append_with(pool, conversation_id, role, content, tokens, "", "").await
}

/// Appends one message with the sender and mailbox thread it belongs to.
///
/// `sender` and `thread_id` are stored exactly as supplied; an empty value means the row has no
/// recorded identity or thread, which is how every older turn is read. The chat prompt still uses
/// [`history`], so these metadata fields never change what the model sees.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for any role other than `user` or `assistant`, and
/// [`AerieError::Storage`] when the insert fails, for example when the conversation does not exist.
pub async fn append_with(
    pool: &AnyPool,
    conversation_id: &str,
    role: &str,
    content: &str,
    tokens: i64,
    sender: &str,
    thread_id: &str,
) -> Result<()> {
    if role != "user" && role != "assistant" {
        return Err(AerieError::Invalid(format!(
            "a message role is user or assistant, not {role:?}"
        )));
    }
    sqlx::query(
        "INSERT INTO messages \
         (conversation_id, role, content, tokens, created_at, sender, thread_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(conversation_id)
    .bind(role)
    .bind(content)
    .bind(tokens)
    .bind(now_unix())
    .bind(sender)
    .bind(thread_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Replaces the newest assistant reply of a conversation with another one.
///
/// The window's retry asks the same question again and shows the new answer in
/// place of the old one. Storing the reply without a second question is what
/// keeps the stored conversation the same as the transcript a person read: a
/// question answered twice is not a conversation with two questions.
///
/// Returns `false` when the conversation has no assistant reply to replace, so
/// the caller can append rather than lose the answer.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the content is empty and
/// [`AerieError::Storage`] when the update fails, for example when the
/// conversation does not exist.
pub async fn replace_last_answer(
    pool: &AnyPool,
    conversation_id: &str,
    content: &str,
    tokens: i64,
) -> Result<bool> {
    replace_last_answer_with(pool, conversation_id, content, tokens, None, None).await
}

/// Replaces the newest assistant reply and updates its metadata when new values are supplied.
///
/// A retry asks the same question again, so a replacement with no new sender or thread keeps the
/// metadata the answer already had rather than clearing who spoke or which mailbox thread it came
/// from. Returns `false` when there is no assistant reply to replace.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the content is empty and [`AerieError::Storage`] when the
/// update fails.
pub async fn replace_last_answer_with(
    pool: &AnyPool,
    conversation_id: &str,
    content: &str,
    tokens: i64,
    sender: Option<&str>,
    thread_id: Option<&str>,
) -> Result<bool> {
    if content.trim().is_empty() {
        return Err(AerieError::Invalid("the message is empty".to_owned()));
    }
    let sender = sender.filter(|value| !value.is_empty());
    let thread_id = thread_id.filter(|value| !value.is_empty());
    let updated = sqlx::query(
        "UPDATE messages SET content = $2, tokens = $3, created_at = $4, \
             sender = COALESCE($5, sender), thread_id = COALESCE($6, thread_id) \
         WHERE id = ( \
             SELECT id FROM messages WHERE conversation_id = $1 AND role = 'assistant' \
             ORDER BY created_at DESC, id DESC LIMIT 1 \
         )",
    )
    .bind(conversation_id)
    .bind(content)
    .bind(tokens)
    .bind(now_unix())
    .bind(sender)
    .bind(thread_id)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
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
    pool: &AnyPool,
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

/// Returns the last `limit` messages with sender and thread metadata, oldest first.
///
/// This is the detailed history read; [`history`] stays the two-column shape the prompt builder
/// uses, so existing prompt callers keep their unchanged input.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn history_detailed(
    pool: &AnyPool,
    conversation_id: &str,
    limit: i64,
) -> Result<Vec<Message>> {
    let limit = limit.max(0);
    let rows = sqlx::query(
        "SELECT role, content, created_at, sender, thread_id FROM ( \
             SELECT id, role, content, created_at, sender, thread_id FROM messages \
             WHERE conversation_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2 \
         ) ORDER BY created_at ASC, id ASC",
    )
    .bind(conversation_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        messages.push(Message {
            role: row.try_get("role")?,
            content: row.try_get("content")?,
            created_at: row.try_get("created_at")?,
            sender: row.try_get("sender")?,
            thread_id: row.try_get("thread_id")?,
        });
    }
    Ok(messages)
}

/// Returns the owner's conversations, newest first, bounded by `limit`.
///
/// Newest means the newest message, so a conversation replied to today is
/// above one created today and left alone. A limit of zero returns no rows.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool, owner_user_id: &str, limit: i64) -> Result<Vec<Summary>> {
    list_titled(pool, owner_user_id, None, limit).await
}

/// Returns the owner's conversations whose titles start with `prefix`.
///
/// The prefix is a SQL `LIKE` pattern built by the caller, which is how the
/// hub scopes a list to one bot without adding a column to the schema. A
/// `None` prefix lists every conversation the owner has. Newest first and
/// bounded exactly like [`list`].
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list_titled(
    pool: &AnyPool,
    owner_user_id: &str,
    prefix: Option<&str>,
    limit: i64,
) -> Result<Vec<Summary>> {
    let limit = limit.max(0);
    // The two statements are literals so sqlx can keep its compile-time shape.
    let rows = match prefix {
        Some(prefix) => {
            sqlx::query(
                "SELECT c.id, c.title, c.created_at, \
                        COALESCE((SELECT MAX(m.created_at) FROM messages m \
                                  WHERE m.conversation_id = c.id), c.created_at) AS updated_at, \
                        (SELECT COUNT(*) FROM messages m \
                         WHERE m.conversation_id = c.id) AS message_count \
                 FROM conversations c \
                 WHERE c.owner_user_id = $1 AND c.title LIKE $2 ESCAPE '\\' \
                 ORDER BY updated_at DESC, c.created_at DESC, c.id DESC LIMIT $3",
            )
            .bind(owner_user_id)
            .bind(prefix)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT c.id, c.title, c.created_at, \
                        COALESCE((SELECT MAX(m.created_at) FROM messages m \
                                  WHERE m.conversation_id = c.id), c.created_at) AS updated_at, \
                        (SELECT COUNT(*) FROM messages m \
                         WHERE m.conversation_id = c.id) AS message_count \
                 FROM conversations c \
                 WHERE c.owner_user_id = $1 \
                 ORDER BY updated_at DESC, c.created_at DESC, c.id DESC LIMIT $2",
            )
            .bind(owner_user_id)
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
    };
    let mut conversations = Vec::with_capacity(rows.len());
    for row in rows {
        conversations.push(Summary {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            message_count: row.try_get("message_count")?,
        });
    }
    Ok(conversations)
}

/// Returns one conversation when it belongs to the owner.
///
/// A conversation that exists under another owner is `None`, so a caller
/// cannot tell "not found" from "not yours".
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(
    pool: &AnyPool,
    owner_user_id: &str,
    conversation_id: &str,
) -> Result<Option<Summary>> {
    let row = sqlx::query(
        "SELECT c.id, c.title, c.created_at, \
                COALESCE((SELECT MAX(m.created_at) FROM messages m \
                          WHERE m.conversation_id = c.id), c.created_at) AS updated_at, \
                (SELECT COUNT(*) FROM messages m \
                 WHERE m.conversation_id = c.id) AS message_count \
         FROM conversations c \
         WHERE c.id = $1 AND c.owner_user_id = $2",
    )
    .bind(conversation_id)
    .bind(owner_user_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Summary {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        message_count: row.try_get("message_count")?,
    }))
}

/// Returns the last `limit` messages of a conversation the owner holds.
///
/// `None` means the conversation does not exist or belongs to another owner.
/// The messages are oldest first, the same order [`history`] uses.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn messages(
    pool: &AnyPool,
    owner_user_id: &str,
    conversation_id: &str,
    limit: i64,
) -> Result<Option<Vec<Message>>> {
    if get(pool, owner_user_id, conversation_id).await?.is_none() {
        return Ok(None);
    }
    let limit = limit.max(0);
    let rows = sqlx::query(
        "SELECT role, content, created_at, sender, thread_id FROM ( \
             SELECT id, role, content, created_at, sender, thread_id FROM messages \
             WHERE conversation_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2 \
         ) ORDER BY created_at ASC, id ASC",
    )
    .bind(conversation_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        messages.push(Message {
            role: row.try_get("role")?,
            content: row.try_get("content")?,
            created_at: row.try_get("created_at")?,
            sender: row.try_get("sender")?,
            thread_id: row.try_get("thread_id")?,
        });
    }
    Ok(Some(messages))
}

/// Replaces a conversation's title, when the owner holds it.
///
/// Returns false when the conversation is not the owner's. Nothing else about
/// the conversation changes: this is the title a person reads, not a message.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the title is empty and
/// [`AerieError::Storage`] when the update fails.
pub async fn rename(
    pool: &AnyPool,
    owner_user_id: &str,
    conversation_id: &str,
    title: &str,
) -> Result<bool> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AerieError::Invalid(
            "the conversation title is empty".to_owned(),
        ));
    }
    let updated =
        sqlx::query("UPDATE conversations SET title = $1 WHERE id = $2 AND owner_user_id = $3")
            .bind(title)
            .bind(conversation_id)
            .bind(owner_user_id)
            .execute(pool)
            .await?;
    Ok(updated.rows_affected() > 0)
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
    async fn sender_and_thread_round_trip_and_replace_preserves_them() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        append_with(store.pool(), &id, "user", "review the mailbox", 1, "", "")
            .await
            .unwrap();
        append_with(
            store.pool(),
            &id,
            "assistant",
            "I read it",
            2,
            "Reviewer",
            "thread-7",
        )
        .await
        .unwrap();
        let detailed = history_detailed(store.pool(), &id, 10).await.unwrap();
        assert_eq!(detailed.len(), 2);
        assert_eq!(detailed[1].sender, "Reviewer");
        assert_eq!(detailed[1].thread_id, "thread-7");
        assert!(detailed[0].sender.is_empty());
        // Prompt history keeps the old role/content shape.
        assert_eq!(
            history(store.pool(), &id, 10).await.unwrap(),
            vec![
                ("user".to_owned(), "review the mailbox".to_owned()),
                ("assistant".to_owned(), "I read it".to_owned()),
            ]
        );
        // Replace without metadata keeps what the answer already had.
        assert!(
            replace_last_answer(store.pool(), &id, "I read it twice", 3)
                .await
                .unwrap()
        );
        let after = messages(store.pool(), &owner, &id, 10)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after[1].content, "I read it twice");
        assert_eq!(after[1].sender, "Reviewer");
        assert_eq!(after[1].thread_id, "thread-7");
        // New metadata can replace it, while empty values still preserve it.
        assert!(
            replace_last_answer_with(store.pool(), &id, "third", 4, Some("Builder"), Some(""),)
                .await
                .unwrap()
        );
        let after = history_detailed(store.pool(), &id, 10).await.unwrap();
        assert_eq!(after[1].sender, "Builder");
        assert_eq!(after[1].thread_id, "thread-7");
        store.close().await;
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
    async fn a_retry_replaces_the_newest_answer_and_keeps_the_question() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        append(store.pool(), &id, "user", "what failed?", 1)
            .await
            .unwrap();
        append(store.pool(), &id, "assistant", "two tests", 2)
            .await
            .unwrap();

        assert!(
            replace_last_answer(store.pool(), &id, "one test, about time", 3)
                .await
                .unwrap()
        );
        assert_eq!(
            history(store.pool(), &id, 10).await.unwrap(),
            vec![
                ("user".to_owned(), "what failed?".to_owned()),
                ("assistant".to_owned(), "one test, about time".to_owned()),
            ]
        );

        // A conversation with no reply has nothing to replace, and the caller
        // appends instead.
        let other = create(store.pool(), &owner, "Empty").await.unwrap();
        assert!(
            !replace_last_answer(store.pool(), &other, "an answer", 0)
                .await
                .unwrap()
        );
        assert!(history(store.pool(), &other, 10).await.unwrap().is_empty());
        assert!(
            replace_last_answer(store.pool(), &other, "   ", 0)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_unknown_role_is_refused() {
        let (store, owner) = store_with_owner().await;
        let id = create(store.pool(), &owner, "Chat").await.unwrap();
        assert!(append(store.pool(), &id, "system", "x", 0).await.is_err());
    }

    #[tokio::test]
    async fn a_list_is_newest_first_and_bounded() {
        let (store, owner) = store_with_owner().await;
        let older = create(store.pool(), &owner, "Older").await.unwrap();
        let newer = create(store.pool(), &owner, "Newer").await.unwrap();
        // The creation time is the same second in a fast test, so the timestamps are stated.
        sqlx::query("UPDATE conversations SET created_at = 10 WHERE id = $1")
            .bind(&older)
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE conversations SET created_at = 20 WHERE id = $1")
            .bind(&newer)
            .execute(store.pool())
            .await
            .unwrap();
        append(store.pool(), &older, "user", "hello", 0)
            .await
            .unwrap();
        let listed = list(store.pool(), &owner, 10).await.unwrap();
        assert_eq!(listed.len(), 2);
        // The reply makes `older` the newest conversation even though it was created first.
        assert_eq!(listed[0].id, older);
        assert_eq!(listed[0].message_count, 1);
        assert!(listed[0].updated_at >= 10);
        assert_eq!(listed[1].id, newer);
        assert_eq!(list(store.pool(), &owner, 1).await.unwrap().len(), 1);
        assert!(list(store.pool(), &owner, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_title_prefix_scopes_a_list_to_one_bot() {
        let (store, owner) = store_with_owner().await;
        let reviewer = create(store.pool(), &owner, "Reviewer · first")
            .await
            .unwrap();
        create(store.pool(), &owner, "Implementer · second")
            .await
            .unwrap();
        let listed = list_titled(store.pool(), &owner, Some("Reviewer · %"), 10)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, reviewer);
    }

    #[tokio::test]
    async fn one_owners_history_is_not_another_owners() {
        let (store, owner) = store_with_owner().await;
        // The store's own rows are what the scoping has to hold for: the test makes a second owner
        // and a conversation that belongs to them.
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, created_at) \
             VALUES ('owner-2', 'other', 'x', 'owner', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let mine = create(store.pool(), &owner, "Mine").await.unwrap();
        let theirs = create(store.pool(), "owner-2", "Theirs").await.unwrap();
        append(store.pool(), &theirs, "user", "secret", 0)
            .await
            .unwrap();
        assert!(get(store.pool(), &owner, &theirs).await.unwrap().is_none());
        assert!(
            messages(store.pool(), &owner, &theirs, 10)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            !rename(store.pool(), &owner, &theirs, "Stolen")
                .await
                .unwrap()
        );
        assert!(
            rename(store.pool(), &owner, &mine, "Renamed")
                .await
                .unwrap()
        );
        assert_eq!(
            get(store.pool(), &owner, &mine)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Renamed"
        );
        assert!(rename(store.pool(), &owner, &mine, " ").await.is_err());
    }
}
