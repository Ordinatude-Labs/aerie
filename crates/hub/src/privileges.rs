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

/// The path that turns full permissions on and off.
pub const MODE_PATH: &str = "/privileges/mode";

/// The grants that last as long as this process.
///
/// A `HashSet` of `(subject, tool, action hash)`, because that triple is what a decision is about. It
/// starts empty on every start, which is the whole meaning of "for this session".
static SESSION: Mutex<Option<HashSet<(String, String, String)>>> = Mutex::new(None);

/// The bots answering every privilege request for themselves, for the life of this process.
///
/// **Full permissions is a mode, not a grant** (ADR 0044). A bot on this list does not raise a card:
/// the answer is allowed, and the call is recorded as auto-allowed. Nothing is written to the store,
/// so the mode is gone at every start, and turning it off leaves no standing permission behind.
///
/// It turns the gate's *ask* into *allow* and leaves *refuse* alone: a destructive action is not a
/// question for the person in front of it, and a mode that lifted that would be a different product.
static FULL: Mutex<Option<HashSet<String>>> = Mutex::new(None);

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

/// Puts one bot in, or out of, full permissions.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the subject is empty or the mode is not one of the two, and
/// [`AerieError::Internal`] when the lock cannot be taken.
pub fn set_mode(subject: &str, mode: &str) -> Result<()> {
    let subject = subject.trim();
    if subject.is_empty() {
        return Err(AerieError::Invalid(
            "full permissions names the bot it applies to".to_owned(),
        ));
    }
    let full = match mode.trim() {
        "full" | "full-permissions" => true,
        "ask" | "normal" => false,
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a mode; use ask or full"
            )));
        }
    };
    let mut guard = FULL
        .lock()
        .map_err(|_| AerieError::Internal("the full-permission modes were poisoned".to_owned()))?;
    let set = guard.get_or_insert_with(HashSet::new);
    if full {
        set.insert(subject.to_owned());
    } else {
        set.remove(subject);
    }
    Ok(())
}

/// Says whether one bot is answering its own privilege requests.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the lock cannot be taken.
pub fn is_full(subject: &str) -> Result<bool> {
    let guard = FULL
        .lock()
        .map_err(|_| AerieError::Internal("the full-permission modes were poisoned".to_owned()))?;
    Ok(guard
        .as_ref()
        .is_some_and(|set| set.contains(subject.trim())))
}

/// Every bot in full permissions, for the footer and the transcript's marker.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the lock cannot be taken.
pub fn full_subjects() -> Result<Vec<String>> {
    let guard = FULL
        .lock()
        .map_err(|_| AerieError::Internal("the full-permission modes were poisoned".to_owned()))?;
    let mut list: Vec<String> = guard
        .as_ref()
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default();
    list.sort();
    Ok(list)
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
        // The bots that answer their own requests right now. Session state, so a restart empties it.
        "full_permissions": full_subjects()?,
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

/// One mode change from the window.
#[derive(serde::Deserialize)]
struct ModeChange {
    subject: String,
    mode: String,
}

/// Turns full permissions on or off for one bot, and returns the state the window draws next.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not a mode change or the mode is not one of the
/// two, and [`AerieError::Storage`] when the snapshot cannot be read.
pub async fn change_mode(pool: &AnyPool, body: &[u8]) -> Result<HttpAnswer> {
    let Ok(change) = serde_json::from_slice::<ModeChange>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a mode change: it needs a subject and ask or full".to_owned(),
        ));
    };
    set_mode(&change.subject, &change.mode)?;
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
    async fn full_permissions_is_a_session_mode_and_not_a_grant() {
        // ADR 0044: a mode answers the card for you. It is memory, so a restart asks again, and it
        // leaves no standing grant behind when it is turned off.
        let store = aerie_store::Store::open_memory().await.unwrap();
        set_mode("Aerie", "full").unwrap();
        assert!(is_full("Aerie").unwrap());
        assert!(!is_full("Reviewer").unwrap(), "a mode is per bot");
        set_mode("Aerie", "ask").unwrap();
        assert!(!is_full("Aerie").unwrap());
        let listed = aerie_store::privileges::standing_grants(store.pool())
            .await
            .unwrap();
        assert!(
            listed.is_empty(),
            "a mode must not write a grant: {listed:?}"
        );
        assert!(set_mode("", "full").is_err(), "a mode names the bot");
        assert!(
            set_mode("Aerie", "sometimes").is_err(),
            "two modes, no more"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_snapshot_reports_which_bots_answer_their_own_requests() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        set_mode("Aerie", "full").unwrap();
        let body = snapshot(store.pool()).await.unwrap();
        assert_eq!(body["full_permissions"][0], "Aerie");
        set_mode("Aerie", "ask").unwrap();
        let body = snapshot(store.pool()).await.unwrap();
        assert!(body["full_permissions"].as_array().unwrap().is_empty());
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
