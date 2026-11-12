//! What a person said while the assistant was working.
//!
//! A turn can take a minute. Three things can happen to a message that arrives during one, and the
//! design asks for all three: it can **queue** behind the turn, it can be **steered** into the turn
//! at its next safe point, or it can be **cancelled** before it is read. A fourth — starting a
//! second turn — is what happens without this module, and it is the worst of them: the assistant
//! answers a question the first turn was about to make irrelevant.
//!
//! # The order is the only order
//!
//! A message's place is `(created_at, id)`: two messages in the same second are ordered by their
//! identifiers, so two clients that send at once agree about which came first. The queue is read in
//! that order and never out of it, because a queue that reorders is a queue nobody trusts.
//!
//! # A cancelled message is kept
//!
//! Taking a message back is a fact about the conversation. The row stays with `cancelled` on it, so
//! the transcript and the command that lists the queue can say what happened rather than showing a
//! gap.
//!
//! # Steering is a request, not a delivery
//!
//! [`steer`] marks a message `steering`; the turn that is running is what reads it, through
//! [`take_steering`], and that is what marks it `sent`. Marking it `sent` when the person asks
//! would be a promise the turn has not kept.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// Where one queued message is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Waiting for a turn.
    Pending,
    /// Asked to be folded into the running turn.
    Steering,
    /// Read by a turn.
    Sent,
    /// Taken back by the person who sent it.
    Cancelled,
}

impl State {
    /// Every state the schema accepts.
    pub const ALL: [Self; 4] = [Self::Pending, Self::Steering, Self::Sent, Self::Cancelled];

    /// The state as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Steering => "steering",
            Self::Sent => "sent",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text.trim())
    }

    /// True when the message is still waiting for something.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Steering)
    }
}

/// One queued message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Queued {
    /// The message identifier.
    pub id: String,
    /// The conversation it belongs to.
    pub conversation_id: String,
    /// Who said it.
    pub user_id: String,
    /// What they said.
    pub body: String,
    /// Where it is.
    pub state: State,
    /// When it arrived.
    pub created_at: i64,
}

/// Adds one message to a conversation's queue and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the conversation is not named or the body is empty, because
/// an empty message would be read as a turn that asks nothing.
pub async fn enqueue(
    pool: &AnyPool,
    conversation_id: &str,
    user_id: &str,
    body: &str,
) -> Result<String> {
    let conversation_id = conversation_id.trim();
    if conversation_id.is_empty() {
        return Err(AerieError::Invalid(
            "a queued message belongs to a conversation".to_owned(),
        ));
    }
    if body.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a queued message is not empty".to_owned(),
        ));
    }
    let now = now_unix();
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO message_queue \
         (id, conversation_id, user_id, body, state, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'pending', $5, $5)",
    )
    .bind(&id)
    .bind(conversation_id)
    .bind(user_id)
    .bind(body)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns the messages still waiting, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn open(pool: &AnyPool, conversation_id: &str) -> Result<Vec<Queued>> {
    let rows = sqlx::query(
        "SELECT id, conversation_id, user_id, body, state, created_at FROM message_queue \
         WHERE conversation_id = $1 AND state IN ('pending', 'steering') \
         ORDER BY created_at, id",
    )
    .bind(conversation_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_queued).collect()
}

/// Returns every message of one conversation, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn all(pool: &AnyPool, conversation_id: &str, limit: i64) -> Result<Vec<Queued>> {
    let rows = sqlx::query(
        "SELECT id, conversation_id, user_id, body, state, created_at FROM message_queue \
         WHERE conversation_id = $1 ORDER BY created_at, id LIMIT $2",
    )
    .bind(conversation_id)
    .bind(limit.clamp(1, 500))
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_queued).collect()
}

/// Marks one message for the running turn to fold in.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such message in this conversation, and
/// [`AerieError::Invalid`] when it is not waiting: a message that was already read cannot be
/// steered, and one that was cancelled stays cancelled.
pub async fn steer(pool: &AnyPool, conversation_id: &str, id: &str) -> Result<()> {
    transition(
        pool,
        conversation_id,
        id,
        State::Steering,
        &[State::Pending],
    )
    .await
}

/// Takes one message back before a turn reads it.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such message in this conversation, and
/// [`AerieError::Invalid`] when it is already sent.
pub async fn cancel(pool: &AnyPool, conversation_id: &str, id: &str) -> Result<()> {
    transition(
        pool,
        conversation_id,
        id,
        State::Cancelled,
        &[State::Pending, State::Steering],
    )
    .await
}

/// Moves one message to `to` when it is in one of `from`.
async fn transition(
    pool: &AnyPool,
    conversation_id: &str,
    id: &str,
    to: State,
    from: &[State],
) -> Result<()> {
    let current: Option<String> = sqlx::query_scalar(
        "SELECT state FROM message_queue WHERE id = $1 AND conversation_id = $2",
    )
    .bind(id)
    .bind(conversation_id)
    .fetch_optional(pool)
    .await?;
    let Some(current) = current else {
        return Err(AerieError::NotFound(format!(
            "a message {id} in conversation {conversation_id}"
        )));
    };
    let current = State::parse(&current).ok_or_else(|| {
        AerieError::Storage(format!(
            "message {id} holds a state this build does not know"
        ))
    })?;
    if !from.contains(&current) {
        return Err(AerieError::Invalid(format!(
            "the message is {}, and a message can only be moved from {}",
            current.as_str(),
            from.iter()
                .map(|state| state.as_str())
                .collect::<Vec<_>>()
                .join(" or ")
        )));
    }
    sqlx::query("UPDATE message_queue SET state = $1, updated_at = $2 WHERE id = $3")
        .bind(to.as_str())
        .bind(now_unix())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the next message a running turn should read, and marks it sent.
///
/// A steering message is read before a pending one: the person asked for it to join the turn that
/// is running, and the turn that ignores it until later is the turn that answered the wrong
/// question. `None` means the queue is empty.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn take_next(pool: &AnyPool, conversation_id: &str) -> Result<Option<Queued>> {
    let row = sqlx::query(
        "SELECT id, conversation_id, user_id, body, state, created_at FROM message_queue \
         WHERE conversation_id = $1 AND state IN ('steering', 'pending') \
         ORDER BY CASE state WHEN 'steering' THEN 0 ELSE 1 END, created_at, id LIMIT 1",
    )
    .bind(conversation_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let queued = row_to_queued(&row)?;
    // The update is conditional on the state the read saw, so two turns cannot both take the same
    // message: the second update matches nothing and the first still owns it.
    let claimed = sqlx::query(
        "UPDATE message_queue SET state = 'sent', updated_at = $1 \
         WHERE id = $2 AND state = $3",
    )
    .bind(now_unix())
    .bind(&queued.id)
    .bind(queued.state.as_str())
    .execute(pool)
    .await?
    .rows_affected();
    if claimed == 0 {
        // Somebody else took it between the read and the write; the caller tries again.
        return Ok(None);
    }
    Ok(Some(Queued {
        state: State::Sent,
        ..queued
    }))
}

/// Returns how many messages are waiting, which is what a client shows as a badge.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn waiting(pool: &AnyPool, conversation_id: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM message_queue WHERE conversation_id = $1 \
         AND state IN ('pending', 'steering')",
    )
    .bind(conversation_id)
    .fetch_one(pool)
    .await?)
}

/// Returns how many messages one person has waiting across every conversation.
///
/// The queue is per conversation, but the dashboard's attention card asks about the installation's
/// owner: a message waiting behind a turn is work the manager cannot see otherwise. A conversation
/// identifier is not required because the row already names the person who wrote it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn waiting_for(pool: &AnyPool, user_id: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM message_queue WHERE user_id = $1 \
         AND state IN ('pending', 'steering')",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?)
}

fn row_to_queued(row: &sqlx::any::AnyRow) -> Result<Queued> {
    let state: String = row.try_get("state")?;
    Ok(Queued {
        id: row.try_get("id")?,
        conversation_id: row.try_get("conversation_id")?,
        user_id: row.try_get("user_id")?,
        body: row.try_get("body")?,
        state: State::parse(&state).ok_or_else(|| {
            AerieError::Storage(format!(
                "a message holds the state {state:?}, which is not one"
            ))
        })?,
        created_at: row.try_get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_message_waits_is_steered_and_the_turn_reads_it_once() {
        let store = crate::Store::open_memory().await.unwrap();
        let first = enqueue(store.pool(), "conv-1", "owner", "and also check the logs")
            .await
            .unwrap();
        let second = enqueue(store.pool(), "conv-1", "owner", "then stop")
            .await
            .unwrap();
        assert_eq!(waiting(store.pool(), "conv-1").await.unwrap(), 2);

        // A steering message is read first, whatever its age.
        steer(store.pool(), "conv-1", &second).await.unwrap();
        let taken = take_next(store.pool(), "conv-1")
            .await
            .unwrap()
            .expect("a message");
        assert_eq!(taken.id, second);
        assert_eq!(taken.state, State::Sent);

        // The same message is not read twice.
        let taken = take_next(store.pool(), "conv-1")
            .await
            .unwrap()
            .expect("the other message");
        assert_eq!(taken.id, first);
        assert!(take_next(store.pool(), "conv-1").await.unwrap().is_none());
        assert_eq!(waiting(store.pool(), "conv-1").await.unwrap(), 0);

        // Everything is still listed, and the sent ones say so.
        let all = all(store.pool(), "conv-1", 10).await.unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|queued| queued.state == State::Sent));
        store.close().await;
    }

    #[tokio::test]
    async fn a_cancelled_message_is_kept_and_never_read() {
        let store = crate::Store::open_memory().await.unwrap();
        let id = enqueue(store.pool(), "conv-1", "owner", "never mind")
            .await
            .unwrap();
        cancel(store.pool(), "conv-1", &id).await.unwrap();
        assert!(take_next(store.pool(), "conv-1").await.unwrap().is_none());
        let rows = all(store.pool(), "conv-1", 10).await.unwrap();
        assert_eq!(rows.len(), 1, "a cancelled message is kept");
        assert_eq!(rows[0].state, State::Cancelled);

        // A cancelled message cannot be steered, and a sent one cannot be cancelled.
        let refused = steer(store.pool(), "conv-1", &id).await.unwrap_err();
        assert_eq!(refused.code(), "invalid");
        let sent = enqueue(store.pool(), "conv-1", "owner", "read me")
            .await
            .unwrap();
        take_next(store.pool(), "conv-1").await.unwrap();
        let refused = cancel(store.pool(), "conv-1", &sent).await.unwrap_err();
        assert_eq!(refused.code(), "invalid");
        assert!(
            refused.message().contains("pending or steering"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_owner_s_waiting_count_spans_every_conversation() {
        let store = crate::Store::open_memory().await.unwrap();
        enqueue(store.pool(), "conv-1", "owner", "one")
            .await
            .unwrap();
        enqueue(store.pool(), "conv-2", "owner", "two")
            .await
            .unwrap();
        enqueue(store.pool(), "conv-2", "someone-else", "not the owner")
            .await
            .unwrap();
        assert_eq!(waiting_for(store.pool(), "owner").await.unwrap(), 2);
        assert_eq!(waiting_for(store.pool(), "someone-else").await.unwrap(), 1);
        // A sent or cancelled message no longer waits.
        let id = enqueue(store.pool(), "conv-1", "owner", "three")
            .await
            .unwrap();
        cancel(store.pool(), "conv-1", &id).await.unwrap();
        assert_eq!(waiting_for(store.pool(), "owner").await.unwrap(), 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_message_belongs_to_its_conversation_and_is_ordered() {
        let store = crate::Store::open_memory().await.unwrap();
        let first = enqueue(store.pool(), "conv-1", "owner", "one")
            .await
            .unwrap();
        let other = enqueue(store.pool(), "conv-2", "owner", "two")
            .await
            .unwrap();
        // A message of another conversation cannot be steered or cancelled through this one.
        assert_eq!(
            steer(store.pool(), "conv-1", &other)
                .await
                .unwrap_err()
                .code(),
            "not_found"
        );
        assert_eq!(waiting(store.pool(), "conv-1").await.unwrap(), 1);
        assert_eq!(waiting(store.pool(), "conv-2").await.unwrap(), 1);
        // Two messages in the same second are ordered by identifier, which is stable but not
        // predictable, so the assertion that does not depend on it is the one about steering.
        let second = enqueue(store.pool(), "conv-1", "owner", "three")
            .await
            .unwrap();
        steer(store.pool(), "conv-1", &second).await.unwrap();
        let taken = take_next(store.pool(), "conv-1").await.unwrap().unwrap();
        assert_eq!(taken.id, second, "a steering message is read first");
        let taken = take_next(store.pool(), "conv-1").await.unwrap().unwrap();
        assert_eq!(taken.id, first);
        assert!(take_next(store.pool(), "conv-1").await.unwrap().is_none());
        // An empty message is refused: it would be a turn that asks nothing.
        assert_eq!(
            enqueue(store.pool(), "conv-1", "owner", "   ")
                .await
                .unwrap_err()
                .code(),
            "invalid"
        );
        assert_eq!(
            enqueue(store.pool(), " ", "owner", "hello")
                .await
                .unwrap_err()
                .code(),
            "invalid"
        );
        store.close().await;
    }
}
