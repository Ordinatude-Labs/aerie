//! The window's conversations: the stored history behind the transcript.
//!
//! The chat route is OpenAI's shape and knows nothing about a title, a list, or
//! a bot. The window needs those, so this module serves them on the `/window/`
//! prefix: a bounded list for one owner and one bot, one conversation's
//! messages, a new conversation, the two turns of a finished exchange, and the
//! replacement of the newest answer when the window retries it.
//!
//! It is the window's owner path, not a tool. Every request must come from
//! loopback, the same rule the other window reads follow (ADR 0032), and no
//! route here authenticates an API key: a bot cannot call it, and a remote
//! caller cannot read another installation's transcript.
//!
//! A conversation belongs to one bot, and the schema has no bot column. The bot
//! therefore lives in the title as `"<bot> · <subject>"`, which the list scopes
//! with a prefix. The title is a label a person reads; it grants nothing.

use std::net::SocketAddr;

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row};

use crate::admin_api::Answer;

/// The list and create path.
pub const PATH: &str = "/window/conversations";

/// The prefix of one conversation and its messages.
pub const ITEM_PREFIX: &str = "/window/conversations/";

/// The title a conversation starts with before its first question names it.
pub const DEFAULT_SUBJECT: &str = "New conversation";

/// The most characters a subject keeps.
const SUBJECT_LIMIT: usize = 120;

/// The most conversations a list returns.
const LIST_LIMIT: i64 = 50;

/// The most messages one history read returns.
const HISTORY_LIMIT: i64 = 200;

/// The separator between the bot and the subject in a title.
const SEPARATOR: &str = " · ";

/// Answers one conversation request.
///
/// The shape is `/window/conversations` for a list (`GET`) or a new
/// conversation (`POST`), `/window/conversations/<id>` for a history (`GET`) or
/// a title update (`POST`), and `/window/conversations/<id>/messages` for an
/// appended turn or a replaced answer (`POST`, with `"replace": true` to
/// replace the newest assistant reply). `target` carries the query string;
/// `body` is the request body.
///
/// # Errors
///
/// This returns refusals as [`Answer`] values rather than Rust errors: the
/// caller writes one HTTP response either way. A store failure is `500` with a
/// sentence that carries no row and no secret.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    target: &str,
    body: &[u8],
    peer: SocketAddr,
) -> Answer {
    if !peer.ip().is_loopback() {
        return refusal(
            403,
            "the window reads its conversations on the machine the hub runs on",
        );
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let rest = path.strip_prefix(ITEM_PREFIX);
    let (id, messages) = match rest {
        None => ("", false),
        Some("") => ("", false),
        Some(tail) => match tail.split_once('/') {
            None => (tail, false),
            Some((id, "messages")) if !id.is_empty() => (id, true),
            Some(_) => return refusal(404, "no such conversation path"),
        },
    };
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner.user_id.to_string(),
        Err(error) => {
            tracing::warn!(%error, "the conversation route has no owner");
            return refusal(404, "this hub has no owner yet");
        }
    };
    let outcome = match (method, id, messages) {
        ("GET", "", false) => list(pool, &owner, query).await,
        ("POST", "branch", false) => branch(pool, &owner, body).await,
        ("POST", "search", false) => search(pool, &owner, body).await,
        ("POST", "", false) => create(pool, &owner, body).await,
        ("GET", id, false) => history(pool, &owner, id, query).await,
        ("POST", id, false) => rename(pool, &owner, id, body).await,
        ("POST", id, true) => append(pool, &owner, id, body).await,
        _ => return refusal(405, "use GET to read and POST to write a conversation"),
    };
    match outcome {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!(%error, "a conversation request failed");
            match error {
                AerieError::Invalid(message) => refusal(400, &message),
                AerieError::NotFound(what) => refusal(404, &format!("no such {what}")),
                AerieError::PolicyDenied(message) => refusal(403, &message),
                _ => refusal(500, "the conversation store failed"),
            }
        }
    }
}

/// Copy a transcript prefix in a single transaction. The original stays untouched.
/// Count backwards so a window holding only the latest 200 messages can branch safely.
async fn branch(pool: &AnyPool, owner: &str, body: &[u8]) -> Result<Answer> {
    #[derive(serde::Deserialize)]
    struct Branch {
        id: String,
        omit: i64,
        expected: i64,
    }
    let request: Branch = serde_json::from_slice(body)
        .map_err(|_| AerieError::Invalid("Expected a saved conversation and range".into()))?;
    let source = aerie_store::conversations::get(pool, owner, &request.id)
        .await?
        .ok_or_else(|| AerieError::NotFound("conversation".into()))?;
    if request.omit < 0
        || request.omit > source.message_count
        || request.expected != source.message_count
    {
        return Err(AerieError::Invalid(
            "The conversation changed. Reopen it before branching.".into(),
        ));
    }
    let (bot, subject) = split_title(&source.title);
    let id = aerie_core::ConversationId::new().to_string();
    let title = titled(
        bot,
        &format!(
            "Branch {} · {}",
            id.chars().rev().take(5).collect::<String>(),
            subject
        ),
    );
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO conversations (id, owner_user_id, title, created_at) VALUES ($1,$2,$3,$4)",
    )
    .bind(&id)
    .bind(owner)
    .bind(&title)
    .bind(aerie_core::now_unix())
    .execute(&mut *tx)
    .await?;
    let count = request.expected - request.omit;
    let copied = sqlx::query(
        "INSERT INTO messages (conversation_id,role,content,tokens,created_at,sender,thread_id)
        SELECT $1,role,content,tokens,created_at,sender,thread_id FROM messages
        WHERE conversation_id=$2 ORDER BY created_at,id LIMIT $3",
    )
    .bind(&id)
    .bind(&request.id)
    .bind(count)
    .execute(&mut *tx)
    .await?;
    if i64::try_from(copied.rows_affected()).ok() != Some(count) {
        return Err(AerieError::Invalid(
            "The conversation changed during branching.".into(),
        ));
    }
    tx.commit().await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({"id":id,"title":title}),
    })
}

/// Page matches inside the same owner boundary as history. Search terms stay out of URLs.
/// The ordinal counts user and assistant messages in the same order as the history reader.
async fn search(pool: &AnyPool, owner: &str, body: &[u8]) -> Result<Answer> {
    #[derive(serde::Deserialize)]
    struct Search {
        query: String,
        #[serde(default)]
        offset: i64,
    }
    let request: Search = serde_json::from_slice(body)
        .map_err(|_| AerieError::Invalid("Expected a search query".into()))?;
    let term = request.query.trim();
    if term.is_empty() || term.chars().count() > 256 || request.offset < 0 {
        return Err(AerieError::Invalid(
            "Use 1 to 256 characters and a nonnegative offset".into(),
        ));
    }
    let pattern = format!("%{}", like_prefix(term));
    let rows = sqlx::query(
        "WITH hits AS (
            SELECT c.id AS conversation, c.title, m.id AS item, m.role, m.content, m.created_at,
                   ROW_NUMBER() OVER (PARTITION BY c.id ORDER BY m.created_at, m.id) - 1 AS ordinal
            FROM conversations c JOIN messages m ON m.conversation_id = c.id
            WHERE c.owner_user_id = $1
        ), results AS (
            SELECT * FROM hits WHERE LOWER(content) LIKE LOWER($2) ESCAPE '\\'
            UNION ALL
            SELECT id, title, -1, 'title', title, created_at, -1 FROM conversations
            WHERE owner_user_id = $1 AND LOWER(title) LIKE LOWER($2) ESCAPE '\\'
        )
        SELECT * FROM results ORDER BY created_at DESC, conversation DESC, item DESC LIMIT 31 OFFSET $3"
    ).bind(owner).bind(pattern).bind(request.offset).fetch_all(pool).await?;
    let mut hits = Vec::new();
    for row in rows.iter().take(30) {
        let title: String = row.try_get("title")?;
        let (bot, subject) = split_title(&title);
        let content: String = row.try_get("content")?;
        let lower = content.to_lowercase();
        let start = lower
            .find(&term.to_lowercase())
            .map_or(0, |i| lower[..i].chars().count().saturating_sub(40));
        let excerpt: String = content.chars().skip(start).take(180).collect();
        hits.push(serde_json::json!({
            "bot":bot,"title":subject,"excerpt":excerpt,
            "id":row.try_get::<String,_>("conversation")?,
            "message_id":row.try_get::<i64,_>("item")?,
            "ordinal":row.try_get::<i64,_>("ordinal")?,
            "role":row.try_get::<String,_>("role")?
        }));
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({"hits":hits,"more":rows.len()>30}),
    })
}

/// Lists the owner's conversations, newest first, scoped to one bot.
async fn list(pool: &AnyPool, owner: &str, query: &str) -> Result<Answer> {
    let bot = query_value(query, "bot").unwrap_or_default().trim();
    let limit = query_value(query, "limit")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(LIST_LIMIT)
        .clamp(1, LIST_LIMIT);
    let prefix = if bot.is_empty() {
        None
    } else {
        Some(like_prefix(&format!("{bot}{SEPARATOR}")))
    };
    let rows =
        aerie_store::conversations::list_titled(pool, owner, prefix.as_deref(), limit).await?;
    let conversations: Vec<serde_json::Value> = rows.iter().map(summary_json).collect();
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "bot": bot,
            "conversations": conversations,
        }),
    })
}

/// Creates a conversation for one bot and returns it.
async fn create(pool: &AnyPool, owner: &str, body: &[u8]) -> Result<Answer> {
    let request = request(body)?;
    let bot = request.bot.trim();
    if bot.is_empty() {
        return Err(AerieError::Invalid(
            "a conversation names the bot it is held with".to_owned(),
        ));
    }
    let subject = request.subject();
    let title = titled(bot, &subject);
    let id = aerie_store::conversations::create(pool, owner, &title).await?;
    let row = aerie_store::conversations::get(pool, owner, &id)
        .await?
        .ok_or_else(|| AerieError::Storage("the conversation was not stored".to_owned()))?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({ "conversation": summary_json(&row) }),
    })
}

/// Returns one conversation and its messages.
async fn history(pool: &AnyPool, owner: &str, id: &str, query: &str) -> Result<Answer> {
    let Some(row) = aerie_store::conversations::get(pool, owner, id).await? else {
        return Err(AerieError::NotFound(format!("conversation {id}")));
    };
    let limit = query_value(query, "limit")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(HISTORY_LIMIT)
        .clamp(0, HISTORY_LIMIT);
    let messages = aerie_store::conversations::messages(pool, owner, id, limit)
        .await?
        .unwrap_or_default();
    let messages: Vec<serde_json::Value> = messages
        .iter()
        .map(|message| {
            serde_json::json!({
                "role": message.role,
                "content": message.content,
                "created_at": message.created_at,
                "sender": message.sender,
                "thread_id": message.thread_id,
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "conversation": summary_json(&row),
            "messages": messages,
        }),
    })
}

/// Appends one turn to a conversation the owner holds, or replaces the newest
/// answer when the request asks for it.
///
/// A first question renames a conversation from [`DEFAULT_SUBJECT`] to the
/// question, so the history list says what the conversation was about without
/// a second write from the window.
async fn append(pool: &AnyPool, owner: &str, id: &str, body: &[u8]) -> Result<Answer> {
    let request = request(body)?;
    let role = request.role.trim();
    if role != "user" && role != "assistant" {
        return Err(AerieError::Invalid(
            "a message role is user or assistant".to_owned(),
        ));
    }
    if request.content.trim().is_empty() {
        return Err(AerieError::Invalid("the message is empty".to_owned()));
    }
    if request.replace && role != "assistant" {
        return Err(AerieError::Invalid(
            "only an assistant reply is replaced; a question is appended".to_owned(),
        ));
    }
    let Some(row) = aerie_store::conversations::get(pool, owner, id).await? else {
        return Err(AerieError::NotFound(format!("conversation {id}")));
    };
    if request.replace {
        let sender = request.sender.trim();
        let thread_id = request.thread_id.trim();
        let replaced = aerie_store::conversations::replace_last_answer_with(
            pool,
            id,
            request.content.trim(),
            request.tokens.unwrap_or(0),
            (!sender.is_empty()).then_some(sender),
            (!thread_id.is_empty()).then_some(thread_id),
        )
        .await?;
        let conversation = aerie_store::conversations::get(pool, owner, id)
            .await?
            .map(|row| summary_json(&row));
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "ok": true,
                "replaced": replaced,
                "conversation": conversation,
            }),
        });
    }
    // The first question is the title, unless the window already supplied one. The check is on
    // the stored subject and on there being no earlier message, so a second question cannot rename
    // the conversation under the person reading it.
    if role == "user"
        && row.message_count == 0
        && split_title(&row.title).1 == DEFAULT_SUBJECT
        && let Ok(Some(messages)) = aerie_store::conversations::messages(pool, owner, id, 1).await
        && messages.is_empty()
    {
        let (bot, _) = split_title(&row.title);
        if !bot.is_empty() {
            let title = titled(bot, &subject_for(&request.content));
            aerie_store::conversations::rename(pool, owner, id, &title).await?;
        }
    }
    aerie_store::conversations::append_with(
        pool,
        id,
        role,
        request.content.trim(),
        request.tokens.unwrap_or(0),
        request.sender.trim(),
        request.thread_id.trim(),
    )
    .await?;
    let conversation = aerie_store::conversations::get(pool, owner, id)
        .await?
        .map(|row| summary_json(&row));
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "ok": true,
            "replaced": false,
            "conversation": conversation,
        }),
    })
}

/// Replaces a conversation's subject and keeps its bot.
async fn rename(pool: &AnyPool, owner: &str, id: &str, body: &[u8]) -> Result<Answer> {
    let request = request(body)?;
    let subject = request.subject();
    if subject.is_empty() {
        return Err(AerieError::Invalid(
            "a conversation title is empty".to_owned(),
        ));
    }
    let Some(row) = aerie_store::conversations::get(pool, owner, id).await? else {
        return Err(AerieError::NotFound(format!("conversation {id}")));
    };
    let (bot, _) = split_title(&row.title);
    let title = titled(bot, &subject);
    if !aerie_store::conversations::rename(pool, owner, id, &title).await? {
        return Err(AerieError::NotFound(format!("conversation {id}")));
    }
    let row = aerie_store::conversations::get(pool, owner, id)
        .await?
        .ok_or_else(|| AerieError::Storage("the conversation was not stored".to_owned()))?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({ "conversation": summary_json(&row) }),
    })
}

/// One request body, as the window sends it.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct Request {
    /// The bot the conversation is held with.
    bot: String,
    /// The subject a new conversation starts with, or the new title.
    title: String,
    /// The subject under its older name, so an older window still speaks.
    subject: String,
    /// `user` or `assistant`.
    role: String,
    /// What was said.
    content: String,
    /// The provider's output tokens, when it reported them.
    tokens: Option<i64>,
    /// Replace the newest assistant reply instead of appending a turn. The
    /// window's retry asks the question again and shows the new answer where
    /// the old one was, so the stored conversation stays what the person read.
    replace: bool,
    /// The bot that answered the turn, when the window knows it.
    #[serde(default)]
    sender: String,
    /// The mailbox thread the turn belongs to, when one exists.
    #[serde(default)]
    thread_id: String,
}

impl Request {
    /// The subject the message named, or the default.
    fn subject(&self) -> String {
        let named = if self.title.trim().is_empty() {
            self.subject.trim()
        } else {
            self.title.trim()
        };
        if named.is_empty() {
            DEFAULT_SUBJECT.to_owned()
        } else {
            subject_for(named)
        }
    }
}

fn request(body: &[u8]) -> Result<Request> {
    serde_json::from_slice(body)
        .map_err(|_| AerieError::Invalid("the conversation request is not valid JSON".to_owned()))
}

/// The title one conversation is stored under.
fn titled(bot: &str, subject: &str) -> String {
    let bot = bot.trim();
    let subject = subject_for(subject);
    if bot.is_empty() {
        subject
    } else {
        format!("{bot}{SEPARATOR}{subject}")
    }
}

/// Splits a stored title into its bot and subject.
fn split_title(title: &str) -> (&str, &str) {
    match title.split_once(SEPARATOR) {
        Some((bot, subject)) => (bot.trim(), subject.trim()),
        None => ("", title.trim()),
    }
}

/// Cuts a subject to the length a title keeps, on a character boundary.
fn subject_for(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let kept: String = flat.chars().take(SUBJECT_LIMIT).collect();
    if kept.is_empty() {
        DEFAULT_SUBJECT.to_owned()
    } else {
        kept
    }
}

/// Builds the `LIKE` pattern that scopes a list to one bot's title prefix.
fn like_prefix(prefix: &str) -> String {
    let mut pattern = String::with_capacity(prefix.len() + 2);
    for character in prefix.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// Renders one conversation in the shape both the list and a history use.
fn summary_json(row: &aerie_store::conversations::Summary) -> serde_json::Value {
    let (bot, subject) = split_title(&row.title);
    serde_json::json!({
        "id": row.id,
        "title": row.title,
        "subject": subject,
        "bot": bot,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "message_count": row.message_count,
    })
}

/// Returns one query parameter's value.
fn query_value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// Builds a JSON refusal.
fn refusal(status: u16, message: &str) -> Answer {
    Answer {
        status,
        body: serde_json::json!({
            "error": {
                "message": message,
                "type": "aerie_error",
                "code": match status {
                    400 => "invalid_request",
                    403 => "policy_denied",
                    404 => "not_found",
                    405 => "method_not_allowed",
                    _ => "internal",
                },
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41234".parse().unwrap()
    }

    async fn store_with_owner() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        (store, owner.user_id.to_string())
    }

    async fn ask(pool: &AnyPool, method: &str, target: &str, body: &[u8]) -> Answer {
        answer(pool, method, target, body, loopback()).await
    }

    #[tokio::test]
    async fn branch_preserves_the_source_and_only_copies_the_selected_prefix() {
        let (store, owner) = store_with_owner().await;
        let pool = store.pool();
        let id = aerie_store::conversations::create(pool, &owner, "Planner · History")
            .await
            .unwrap();
        for (role, text) in [
            ("user", "first"),
            ("assistant", "answer"),
            ("user", "later"),
        ] {
            aerie_store::conversations::append(pool, &id, role, text, 0)
                .await
                .unwrap();
        }
        let body = serde_json::to_vec(&serde_json::json!({"id":id,"expected":3,"omit":1})).unwrap();
        assert!(branch(pool, "someone-else", &body).await.is_err());
        let reply = ask(pool, "POST", &format!("{PATH}/branch"), &body).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        let new = reply.body["id"].as_str().unwrap();
        let prefix = aerie_store::conversations::messages(pool, &owner, new, 5)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(prefix.len(), 2);
        assert_eq!(prefix[1].content, "answer");
        assert_eq!(
            aerie_store::conversations::messages(pool, &owner, &id, 5)
                .await
                .unwrap()
                .unwrap()
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn search_pages_across_bots_and_treats_wildcards_literally() {
        let (store, owner) = store_with_owner().await;
        let pool = store.pool();
        for n in 0..35 {
            let id = aerie_store::conversations::create(pool, &owner, &format!("Bot {n} · notes"))
                .await
                .unwrap();
            aerie_store::conversations::append(pool, &id, "user", "Needle 50%_", 0)
                .await
                .unwrap();
        }
        let route = format!("{PATH}/search");
        let first = ask(pool, "POST", &route, br#"{"query":"needle 50%_"}"#).await;
        assert_eq!(first.status, 200, "{}", first.body);
        assert_eq!(first.body["hits"].as_array().unwrap().len(), 30);
        assert_eq!(first.body["more"], true);
        let tail = ask(pool, "POST", &route, br#"{"query":"50%_","offset":30}"#).await;
        assert_eq!(tail.body["hits"].as_array().unwrap().len(), 5);
        assert_eq!(tail.body["more"], false);
        let none = search(pool, "another-owner", br#"{"query":"needle"}"#)
            .await
            .unwrap();
        assert_eq!(none.body["hits"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn a_conversation_is_created_listed_and_read_back() {
        let (store, _owner) = store_with_owner().await;
        let created = ask(
            store.pool(),
            "POST",
            PATH,
            br#"{"bot":"Reviewer","title":"Release notes"}"#,
        )
        .await;
        assert_eq!(created.status, 200, "{}", created.body);
        let id = created.body["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(created.body["conversation"]["bot"], "Reviewer");
        assert_eq!(created.body["conversation"]["subject"], "Release notes");

        let listed = ask(
            store.pool(),
            "GET",
            "/window/conversations?bot=Reviewer",
            b"",
        )
        .await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        assert_eq!(listed.body["conversations"][0]["id"], id);
        assert_eq!(listed.body["conversations"][0]["message_count"], 0);

        // Another bot's list does not include it.
        let other = ask(
            store.pool(),
            "GET",
            "/window/conversations?bot=Implementer",
            b"",
        )
        .await;
        assert_eq!(other.body["conversations"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn turns_are_appended_and_the_first_question_titles_the_conversation() {
        let (store, _owner) = store_with_owner().await;
        let created = ask(store.pool(), "POST", PATH, br#"{"bot":"Aerie"}"#).await;
        let id = created.body["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(created.body["conversation"]["subject"], DEFAULT_SUBJECT);

        let target = format!("{ITEM_PREFIX}{id}/messages");
        let user = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"user","content":"What is failing in the build?"}"#,
        )
        .await;
        assert_eq!(user.status, 200, "{}", user.body);
        assert_eq!(
            user.body["conversation"]["title"], "Aerie · What is failing in the build?",
            "the append answer carries the renamed title so the window can update its header"
        );
        let assistant = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"assistant","content":"Two tests, both about time."}"#,
        )
        .await;
        assert_eq!(assistant.status, 200, "{}", assistant.body);

        let history = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{id}"), b"").await;
        assert_eq!(history.status, 200, "{}", history.body);
        assert_eq!(
            history.body["messages"][0]["content"],
            "What is failing in the build?"
        );
        assert_eq!(history.body["messages"][0]["role"], "user");
        assert_eq!(history.body["messages"][1]["role"], "assistant");
        // The first question became the title and the bot prefix stayed.
        assert_eq!(
            history.body["conversation"]["title"],
            "Aerie · What is failing in the build?"
        );
        assert_eq!(history.body["conversation"]["message_count"], 2);
    }

    #[tokio::test]
    async fn sender_and_thread_metadata_round_trip_and_a_retry_preserves_them() {
        let (store, _owner) = store_with_owner().await;
        let created = ask(store.pool(), "POST", PATH, br#"{"bot":"Aerie"}"#).await;
        let id = created.body["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = format!("{ITEM_PREFIX}{id}/messages");
        let user = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"user","content":"read the mailbox"}"#,
        )
        .await;
        assert_eq!(user.status, 200, "{}", user.body);
        let assistant = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"assistant","content":"done","sender":"Reviewer","thread_id":"thread-9"}"#,
        )
        .await;
        assert_eq!(assistant.status, 200, "{}", assistant.body);

        let history = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{id}"), b"").await;
        assert_eq!(history.status, 200, "{}", history.body);
        assert_eq!(history.body["messages"][0]["sender"], "");
        assert_eq!(history.body["messages"][0]["thread_id"], "");
        assert_eq!(history.body["messages"][1]["sender"], "Reviewer");
        assert_eq!(history.body["messages"][1]["thread_id"], "thread-9");

        // A retry that carries no metadata keeps the original sender and thread.
        let replaced = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"assistant","content":"done again","replace":true}"#,
        )
        .await;
        assert_eq!(replaced.status, 200, "{}", replaced.body);
        assert_eq!(replaced.body["replaced"], true);
        let history = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{id}"), b"").await;
        assert_eq!(history.body["messages"][1]["content"], "done again");
        assert_eq!(history.body["messages"][1]["sender"], "Reviewer");
        assert_eq!(history.body["messages"][1]["thread_id"], "thread-9");
    }

    #[tokio::test]
    async fn a_retry_replaces_the_answer_the_person_read() {
        let (store, _owner) = store_with_owner().await;
        let created = ask(store.pool(), "POST", PATH, br#"{"bot":"Aerie"}"#).await;
        let id = created.body["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = format!("{ITEM_PREFIX}{id}/messages");
        ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"user","content":"why did it fail?"}"#,
        )
        .await;
        ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"assistant","content":"a missing key"}"#,
        )
        .await;

        let replaced = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"assistant","content":"a stale key","replace":true}"#,
        )
        .await;
        assert_eq!(replaced.status, 200, "{}", replaced.body);
        assert_eq!(replaced.body["replaced"], true);

        let history = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{id}"), b"").await;
        assert_eq!(history.body["conversation"]["message_count"], 2);
        assert_eq!(history.body["messages"][0]["role"], "user");
        assert_eq!(history.body["messages"][1]["content"], "a stale key");

        // Replacing with no reply stored is refused a lie: it answers `false`
        // so the window can append instead.
        let other = ask(store.pool(), "POST", PATH, br#"{"bot":"Aerie"}"#).await;
        let other_id = other.body["conversation"]["id"].as_str().unwrap();
        let empty = ask(
            store.pool(),
            "POST",
            &format!("{ITEM_PREFIX}{other_id}/messages"),
            br#"{"role":"assistant","content":"an answer","replace":true}"#,
        )
        .await;
        assert_eq!(empty.status, 200, "{}", empty.body);
        assert_eq!(empty.body["replaced"], false);

        // A question is not replaced by a retry.
        let question = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"user","content":"again","replace":true}"#,
        )
        .await;
        assert_eq!(question.status, 400, "{}", question.body);
    }

    #[tokio::test]
    async fn a_bad_turn_is_refused_without_writing() {
        let (store, _owner) = store_with_owner().await;
        let created = ask(store.pool(), "POST", PATH, br#"{"bot":"Aerie"}"#).await;
        let id = created.body["conversation"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = format!("{ITEM_PREFIX}{id}/messages");
        let bad_role = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"tool","content":"rm -rf /"}"#,
        )
        .await;
        assert_eq!(bad_role.status, 400);
        let empty = ask(
            store.pool(),
            "POST",
            &target,
            br#"{"role":"user","content":"   "}"#,
        )
        .await;
        assert_eq!(empty.status, 400);
        let history = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{id}"), b"").await;
        assert_eq!(history.body["conversation"]["message_count"], 0);
    }

    #[tokio::test]
    async fn a_conversation_held_by_another_owner_is_not_found() {
        let (store, owner) = store_with_owner().await;
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, created_at) \
             VALUES ('owner-2', 'other', 'x', 'owner', 9999999999)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let theirs =
            aerie_store::conversations::create(store.pool(), "owner-2", "Reviewer · secret")
                .await
                .unwrap();
        let read = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{theirs}"), b"").await;
        assert_eq!(read.status, 404, "{}", read.body);
        assert!(read.body["messages"].is_null());
        let append = ask(
            store.pool(),
            "POST",
            &format!("{ITEM_PREFIX}{theirs}/messages"),
            br#"{"role":"user","content":"hello"}"#,
        )
        .await;
        assert_eq!(append.status, 404, "{}", append.body);
        // The owner's own list still does not name it.
        let listed = ask(store.pool(), "GET", PATH, b"").await;
        assert_eq!(listed.body["conversations"].as_array().unwrap().len(), 0);
        // And the owner's read path is alive.
        let mine = aerie_store::conversations::create(store.pool(), &owner, "Aerie · mine")
            .await
            .unwrap();
        let read = ask(store.pool(), "GET", &format!("{ITEM_PREFIX}{mine}"), b"").await;
        assert_eq!(read.status, 200, "{}", read.body);
    }

    #[tokio::test]
    async fn a_caller_off_loopback_is_refused() {
        let (store, _owner) = store_with_owner().await;
        let peer: SocketAddr = "192.0.2.5:5555".parse().unwrap();
        for (method, target) in [
            ("GET", PATH),
            ("POST", PATH),
            ("GET", "/window/conversations/anything"),
        ] {
            let answer = answer(store.pool(), method, target, b"{}", peer).await;
            assert_eq!(answer.status, 403, "{method} {target}: {}", answer.body);
        }
    }

    #[test]
    fn a_title_is_split_at_the_first_separator() {
        assert_eq!(split_title("Reviewer · a · b"), ("Reviewer", "a · b"));
        assert_eq!(split_title("no prefix"), ("", "no prefix"));
        assert_eq!(
            titled("Reviewer", "  hello   there "),
            "Reviewer · hello there"
        );
        assert_eq!(titled("", "hello"), "hello");
        assert_eq!(titled("Reviewer", ""), "Reviewer · New conversation");
    }

    #[test]
    fn a_prefix_escapes_the_wildcards() {
        assert_eq!(like_prefix("A%_\\b · "), "A\\%\\_\\\\b · %");
    }
}
