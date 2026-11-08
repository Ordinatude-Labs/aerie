//! The card a person answers, and the grant that follows it.
//!
//! ADR 0044. Two facts live here that the store cannot hold:
//!
//! - **A session grant is memory.** "Allow for this session" means until this hub process exits, so
//!   writing it down would make the word a lie. The store records that the answer was given, and this
//!   module decides whether it is still true.
//! - **The window reads and answers.** `GET /privileges` is what the card draws from, and
//!   `POST /privileges` is the answer. Both are loopback-only, because the person answering is at the
//!   machine the hub runs on.
//!
//! Nothing here executes anything: a decision is a decision, and the tool loop asks again.

use std::collections::HashSet;
use std::sync::Mutex;

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path the card reads and answers.
pub const PATH: &str = "/privileges";

/// The grants that last as long as this process.
///
/// A `HashSet` of `(subject, tool, action hash)`, because that triple is what a decision is about. It
/// starts empty on every start, which is the whole meaning of "for this session".
static SESSION: Mutex<Option<HashSet<(String, String, String)>>> = Mutex::new(None);

/// Records a session grant.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the lock cannot be taken.
pub fn grant_session(subject: &str, tool: &str, action_hash: &str) -> Result<()> {
    let mut guard = SESSION
        .lock()
        .map_err(|_| AerieError::Internal("the session grants were poisoned".to_owned()))?;
    guard.get_or_insert_with(HashSet::new).insert((
        subject.trim().to_owned(),
        tool.trim().to_owned(),
        action_hash.trim().to_owned(),
    ));
    Ok(())
}

/// Says whether this exact action is allowed for the life of the process.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the lock cannot be taken.
pub fn allowed_in_session(subject: &str, tool: &str, action_hash: &str) -> Result<bool> {
    let guard = SESSION
        .lock()
        .map_err(|_| AerieError::Internal("the session grants were poisoned".to_owned()))?;
    Ok(guard.as_ref().is_some_and(|set| {
        set.contains(&(
            subject.trim().to_owned(),
            tool.trim().to_owned(),
            action_hash.trim().to_owned(),
        ))
    }))
}

/// What the window reads: the requests waiting and the grants that stand.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn snapshot(pool: &AnyPool) -> Result<serde_json::Value> {
    let waiting = aerie_store::privileges::pending(pool).await?;
    let standing = aerie_store::privileges::standing_grants(pool).await?;
    let rows = |list: Vec<aerie_store::privileges::Privilege>| {
        list.into_iter()
            .map(|privilege| {
                serde_json::json!({
                    "id": privilege.id,
                    "subject": privilege.subject,
                    "tool": privilege.tool,
                    // The action as the card shows it, which for a command is its argv.
                    "action": serde_json::from_str::<serde_json::Value>(&privilege.action_json)
                        .unwrap_or(serde_json::Value::Null),
                    "action_hash": privilege.action_hash,
                    "scope": privilege.scope,
                    "created_at": privilege.created_at,
                })
            })
            .collect::<Vec<_>>()
    };
    Ok(serde_json::json!({
        "pending": rows(waiting),
        "standing": rows(standing),
    }))
}

/// One answer from the card.
#[derive(serde::Deserialize)]
struct Decision {
    id: String,
    answer: String,
    #[serde(default)]
    by: String,
}

/// Answers one request, and returns the state the card should draw next.
///
/// `answer` is `allow-once`, `allow-session`, `allow-always`, or `refuse`; the store's words are
/// accepted too. A session answer is written for the record and held in memory, in that order, so a
/// crash between the two leaves a row that says the person allowed it and no memory that they did —
/// which is a refusal, and the safe side to land on.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not a decision or the answer is not one of the
/// four, [`AerieError::NotFound`] when there is no such request, and [`AerieError::PolicyDenied`] when
/// it was already answered.
pub async fn decide(pool: &AnyPool, body: &[u8]) -> Result<HttpAnswer> {
    let Ok(decision) = serde_json::from_slice::<Decision>(body) else {
        return Err(AerieError::Invalid(
            "the body is not an answer: it needs an id and one of allow-once, allow-session, \
             allow-always, refuse"
                .to_owned(),
        ));
    };
    let Some(answer) = aerie_store::privileges::Answer::parse(&decision.answer) else {
        return Err(AerieError::Invalid(format!(
            "{:?} is not an answer; use allow-once, allow-session, allow-always, or refuse",
            decision.answer
        )));
    };
    let by = if decision.by.trim().is_empty() {
        "owner"
    } else {
        decision.by.trim()
    };
    // The request itself, so the session grant is keyed on the action rather than on what the caller
    // claims: the id is the only thing the card sends.
    let row = aerie_store::privileges::pending(pool)
        .await?
        .into_iter()
        .find(|privilege| privilege.id == decision.id)
        .ok_or_else(|| {
            AerieError::NotFound(format!(
                "a waiting privilege request with the identifier {:?}",
                decision.id
            ))
        })?;
    aerie_store::privileges::decide(pool, &decision.id, answer, by).await?;
    if answer == aerie_store::privileges::Answer::Session {
        grant_session(&row.subject, &row.tool, &row.action_hash)?;
    }
    Ok(HttpAnswer {
        status: 200,
        body: snapshot(pool).await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn the_four_answers_are_the_four_the_card_offers() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        for (word, expected) in [
            ("allow-once", "once"),
            ("allow-session", "session"),
            ("allow-always", "always"),
            ("refuse", "refused"),
        ] {
            // A different action per answer, because a standing grant is bound to its action and the
            // listing is what this asserts.
            let action = json!({ "argv": ["cargo", "test", word] });
            let id = aerie_store::privileges::request(store.pool(), "Aerie", "run", &action)
                .await
                .unwrap();
            let body = serde_json::to_vec(&json!({ "id": id, "answer": word })).unwrap();
            let answer = decide(store.pool(), &body).await.unwrap();
            assert_eq!(answer.status, 200);
            assert!(answer.body["pending"].as_array().unwrap().is_empty());
            let hash = aerie_store::privileges::action_hash(&action).unwrap();
            let ours = answer.body["standing"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["action_hash"] == hash.as_str());
            match expected {
                // A refusal and a session answer are both *not* standing grants: a refusal allows
                // nothing, and a session grant lives in memory rather than in the listing a person
                // revokes from.
                "refused" | "session" => {
                    assert!(ours.is_none(), "{word} must not be a standing grant");
                }
                _ => {
                    let ours = ours.unwrap_or_else(|| panic!("no standing grant for {word}"));
                    assert_eq!(ours["scope"], expected);
                }
            }
            assert_eq!(
                allowed_in_session("Aerie", "run", &hash).unwrap(),
                expected == "session",
                "only the session answer is a session grant ({word})"
            );
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_session_grant_is_memory_and_says_so_when_it_is_gone() {
        // The store records the answer; the *grant* is this process's memory. A second process —
        // which is what a restart is — starts with nothing.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let action = json!({ "argv": ["cargo", "test"] });
        let id = aerie_store::privileges::request(store.pool(), "Aerie", "run", &action)
            .await
            .unwrap();
        let hash = aerie_store::privileges::action_hash(&action).unwrap();
        let body = serde_json::to_vec(&json!({ "id": id, "answer": "allow-session" })).unwrap();
        decide(store.pool(), &body).await.unwrap();
        assert!(allowed_in_session("Aerie", "run", &hash).unwrap());
        assert!(!allowed_in_session("Reviewer", "run", &hash).unwrap());
        assert!(
            !allowed_in_session("Aerie", "write_file", &hash).unwrap(),
            "a grant names the tool and the action"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_decision_on_a_request_that_does_not_exist_is_refused() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let body = serde_json::to_vec(&json!({ "id": "ghost", "answer": "allow-once" })).unwrap();
        let refused = decide(store.pool(), &body).await.unwrap_err();
        assert!(refused.message().contains("ghost"), "{}", refused.message());
        let nonsense = serde_json::to_vec(&json!({ "id": "x", "answer": "maybe" })).unwrap();
        assert!(decide(store.pool(), &nonsense).await.is_err());
        store.close().await;
    }
}
