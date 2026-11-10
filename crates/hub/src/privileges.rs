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

/// Drops a session grant: the memory is the grant, so removing it is the revocation.
///
/// Returns whether there was one, which is a statement about this process and not about the store.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the lock cannot be taken.
pub fn forget_session(subject: &str, tool: &str, action_hash: &str) -> Result<bool> {
    let mut guard = SESSION
        .lock()
        .map_err(|_| AerieError::Internal("the session grants were poisoned".to_owned()))?;
    Ok(guard.as_mut().is_some_and(|set| {
        set.remove(&(
            subject.trim().to_owned(),
            tool.trim().to_owned(),
            action_hash.trim().to_owned(),
        ))
    }))
}

/// The audit event a card being raised is written under.
pub const REQUEST_EVENT: &str = "privilege.request";

/// The audit event a person's answer is written under.
pub const DECISION_EVENT: &str = "privilege.decision";

/// The audit event one call running under a grant is written under.
pub const USE_EVENT: &str = "privilege.use";

/// Taking a permission away is an event in its own right: the chain has to show not only what was
/// granted but when it stopped being granted.
pub const REVOKE_EVENT: &str = "privilege.revoke";

/// The detail every privilege event carries: who, which tool, which exact action, and a **redacted,
/// truncated** form of the action as the card drew it.
///
/// ADR 0044: no audit row holds content, and never a secret. The action can be a memory entry
/// (`remember`) or a message body (`send_message`); the card shows it to the person who answers,
/// and the chain records the hash plus [`crate::rules::audited_action_text`], which redacts the
/// known secret shapes and cuts the rest. The full text is in `privileges.action_json`, where the
/// card needs it, and nowhere else.
///
/// The result is never here, and neither are the arguments beyond what the preview kept: the chain
/// is a record of a decision, not a copy of what a tool returned.
fn detail(
    subject: &str,
    tool: &str,
    action_hash: &str,
    action: &serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "subject": subject,
        "tool": tool,
        "action_hash": action_hash,
        // The same shape the card draws, redacted and truncated — never the raw action.
        "action_preview": crate::rules::audited_action_text(action),
    })
}

/// Appends one privilege event.
///
/// A failure is logged and not returned, the same rule the tool loop follows: the decision has
/// already been made, so the honest thing is to keep going and say loudly that the record is
/// incomplete. A card that failed to draw because its bookkeeping failed would leave the call
/// waiting for an answer nobody was asked for.
async fn append(pool: &AnyPool, event: &str, detail: serde_json::Value) {
    if let Err(error) = aerie_store::audit::append_audit(pool, None, None, event, &detail).await {
        tracing::error!(%error, event, "a privilege event could not be audited");
    }
}

/// Records that a card was raised for this exact action.
pub(crate) async fn audit_request(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &serde_json::Value,
    request_id: &str,
) {
    let hash = aerie_store::privileges::action_hash(action).unwrap_or_default();
    let mut card = detail(subject, tool, &hash, action);
    card["request"] = serde_json::Value::String(request_id.to_owned());
    append(pool, REQUEST_EVENT, card).await;
}

/// Records a person's answer, and the grant it did or did not leave.
pub(crate) async fn audit_decision(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action_hash: &str,
    action: &serde_json::Value,
    decision: &str,
    by: &str,
) {
    let mut record = detail(subject, tool, action_hash, action);
    record["decision"] = serde_json::Value::String(decision.to_owned());
    record["by"] = serde_json::Value::String(by.to_owned());
    append(pool, DECISION_EVENT, record).await;
}

/// Records that one call ran because a grant covered it.
///
/// `grant` is `once`, `session`, `always`, or `full` for the bot's own preference. Every use names
/// the class the gate decided, so the record says what was allowed and not only by what.
pub(crate) async fn audit_use(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &serde_json::Value,
    grant: &str,
    risk: &str,
) {
    let hash = aerie_store::privileges::action_hash(action).unwrap_or_default();
    let mut record = detail(subject, tool, &hash, action);
    record["grant"] = serde_json::Value::String(grant.to_owned());
    record["risk"] = serde_json::Value::String(risk.to_owned());
    append(pool, USE_EVENT, record).await;
}

/// Puts one bot in, or out of, full permissions.
///
/// The answer is a **stored preference** (ADR 0044, amended by the owner: *"should be allowed to be
/// saved as the preference, but it should be available as a changeable option in the chat by the user
/// and always shown"*). It is not a grant: turning it off leaves no permission behind, and a refusal is
/// still a refusal.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a mode that is not one of the two, and [`AerieError::NotFound`]
/// when no such bot exists.
pub async fn set_mode(pool: &AnyPool, subject: &str, mode: &str) -> Result<()> {
    aerie_store::bots::set_permissions(pool, subject, mode).await
}

/// Says whether one bot answers its own privilege requests.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists, and [`AerieError::Storage`] when the row
/// cannot be read.
pub async fn is_full(pool: &AnyPool, subject: &str) -> Result<bool> {
    Ok(aerie_store::bots::resolve(pool, subject).await?.is_full())
}

/// Every bot whose preference answers its own requests, for the composer and the footer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn full_subjects(pool: &AnyPool) -> Result<Vec<String>> {
    aerie_store::bots::full_permissions(pool).await
}

/// What the window reads: the requests waiting and the grants that stand.
///
/// The standing list holds a `once` or `always` row, and a `session` **answer** whose grant is still
/// in this process's memory. A session answer with no memory behind it is not a grant — that is what
/// "for this session" means — so it is not offered as one, and it is not what a revocation is
/// pointed at.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn snapshot(pool: &AnyPool) -> Result<serde_json::Value> {
    let waiting = aerie_store::privileges::pending(pool).await?;
    let mut standing = aerie_store::privileges::standing_grants(pool).await?;
    let sessions = aerie_store::privileges::session_grants(pool)
        .await?
        .into_iter()
        .filter(|privilege| {
            allowed_in_session(&privilege.subject, &privilege.tool, &privilege.action_hash)
                .unwrap_or(false)
        });
    standing.extend(sessions);
    standing.sort_by_key(|privilege| privilege.created_at);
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
        // The bots whose saved preference is to answer their own requests. A preference, not a
        // grant, and shown wherever it is in force.
        "full_permissions": full_subjects(pool).await?,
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
    audit_decision(
        pool,
        &row.subject,
        &row.tool,
        &row.action_hash,
        &serde_json::from_str(&row.action_json).unwrap_or(serde_json::Value::Null),
        answer.as_str(),
        by,
    )
    .await;
    if answer == aerie_store::privileges::Answer::Session {
        grant_session(&row.subject, &row.tool, &row.action_hash)?;
    }
    Ok(HttpAnswer {
        status: 200,
        body: snapshot(pool).await?,
    })
}

/// The path that revokes a standing grant.
pub const REVOKE_PATH: &str = "/privileges/revoke";

/// One revocation from the window.
#[derive(serde::Deserialize)]
struct Revocation {
    id: String,
}

/// Revokes one standing grant, and returns the state the window draws next.
///
/// A revocation is the safe direction, so it needs no step-up: taking a permission away is a thing a
/// person should always be able to do quickly. A `session` grant is memory, so it is dropped from
/// memory **first** and the row that recorded the answer is deleted after: a crash between the two
/// leaves no grant behind.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body names no grant, [`AerieError::NotFound`] when
/// there is no such grant, and [`AerieError::Internal`] when the session grants cannot be read.
pub async fn revoke(pool: &AnyPool, body: &[u8]) -> Result<HttpAnswer> {
    let Ok(revocation) = serde_json::from_slice::<Revocation>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a revocation: it needs an id".to_owned(),
        ));
    };
    let session = aerie_store::privileges::session_grants(pool)
        .await?
        .into_iter()
        .find(|privilege| privilege.id == revocation.id);
    let removed = match session {
        Some(privilege) => {
            forget_session(&privilege.subject, &privilege.tool, &privilege.action_hash)?;
            aerie_store::privileges::forget_session(pool, &privilege.id).await?;
            Some((privilege.subject, privilege.tool, privilege.action_hash))
        }
        None => {
            // The row is read before it is deleted, because an audit entry that names nothing is
            // not a record of what was taken away.
            let granted = aerie_store::privileges::standing_grants(pool)
                .await?
                .into_iter()
                .find(|privilege| privilege.id == revocation.id);
            aerie_store::privileges::revoke(pool, &revocation.id).await?;
            granted.map(|privilege| (privilege.subject, privilege.tool, privilege.action_hash))
        }
    };
    if let Some((subject, tool, hash)) = removed {
        let mut record = serde_json::json!({
            "subject": subject,
            "tool": tool,
            "action_hash": hash,
        });
        // The revocation is the person's own act, so it carries no risk class of its own: what it
        // inherited is the answer's, and that is on the decision row.
        record["by"] = serde_json::Value::String("owner".to_owned());
        append(pool, REVOKE_EVENT, record).await;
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
    set_mode(pool, &change.subject, &change.mode).await?;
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
                // A refusal allows nothing and leaves no standing grant. A session answer is a
                // standing grant **for as long as this process lives**, so it is listed — with the
                // promise `session` says, which is a different promise from `always`.
                "refused" => {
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
    async fn a_session_grant_is_listed_and_a_revoke_takes_it_back() {
        // "For this session" is a promise a person can see and take back, so it is in the same list
        // as the ones that last: the row says where it came from, and revoking it drops the memory
        // that *is* the grant.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let action = json!({ "argv": ["cargo", "test", "the-session-listing"] });
        let id = aerie_store::privileges::request(store.pool(), "Aerie", "run", &action)
            .await
            .unwrap();
        let hash = aerie_store::privileges::action_hash(&action).unwrap();
        let answer = serde_json::to_vec(&json!({ "id": id, "answer": "allow-session" })).unwrap();
        decide(store.pool(), &answer).await.unwrap();

        let listed = snapshot(store.pool()).await.unwrap();
        let ours = listed["standing"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id.as_str())
            .unwrap_or_else(|| panic!("a session grant is not listed: {listed}"));
        assert_eq!(ours["scope"], "session");
        assert_eq!(
            ours["action"], action,
            "the list shows the action as the card did"
        );

        let revocation = serde_json::to_vec(&json!({ "id": id })).unwrap();
        let after = revoke(store.pool(), &revocation).await.unwrap();
        assert!(
            !after.body["standing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == id.as_str()),
            "the revoked session grant is still listed: {}",
            after.body
        );
        assert!(
            !allowed_in_session("Aerie", "run", &hash).unwrap(),
            "the memory that was the grant is gone"
        );
        assert!(
            aerie_store::privileges::session_grants(store.pool())
                .await
                .unwrap()
                .iter()
                .all(|row| row.id != id),
            "the answer it recorded is gone with it"
        );
        // The chain says what was taken away. A permission that leaves no trace of being withdrawn
        // is one an audit can never show was withdrawn.
        let revoked: Vec<_> = aerie_store::audit::rows_after(store.pool(), 0, 1_000)
            .await
            .unwrap()
            .into_iter()
            .filter(|row| row.action == REVOKE_EVENT)
            .collect();
        assert_eq!(revoked.len(), 1, "one revocation, one row: {revoked:?}");
        assert!(
            revoked[0].detail_json.contains(&hash),
            "the revocation names the action hash it took back"
        );
        store.close().await;
    }

    /// A session answer whose memory is gone — a restart is the ordinary way — is not a grant.
    #[tokio::test]
    async fn a_session_answer_with_no_memory_behind_it_is_not_listed() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let action = json!({ "argv": ["cargo", "test", "the-session-forgotten"] });
        let id = aerie_store::privileges::request(store.pool(), "Aerie", "run", &action)
            .await
            .unwrap();
        // The store's row, without the memory: exactly the state after a restart.
        aerie_store::privileges::decide(
            store.pool(),
            &id,
            aerie_store::privileges::Answer::Session,
            "owner",
        )
        .await
        .unwrap();
        let listed = snapshot(store.pool()).await.unwrap();
        assert!(
            !listed["standing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == id.as_str()),
            "an answer with no memory is not a grant: {listed}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn full_permissions_is_a_saved_preference_and_not_a_grant() {
        // ADR 0044 as amended by the owner: the mode is saved, changeable in the chat, and always
        // shown — and it still leaves no standing grant behind when it is turned off.
        let store = aerie_store::Store::open_memory().await.unwrap();
        let _ = aerie_store::bots::default_bot(store.pool()).await.unwrap();
        aerie_store::bots::add(store.pool(), "Reviewer", "", "")
            .await
            .unwrap();
        set_mode(store.pool(), "Aerie", "full").await.unwrap();
        assert!(is_full(store.pool(), "Aerie").await.unwrap());
        assert!(
            !is_full(store.pool(), "Reviewer").await.unwrap(),
            "a mode is per bot"
        );
        set_mode(store.pool(), "Aerie", "ask").await.unwrap();
        assert!(!is_full(store.pool(), "Aerie").await.unwrap());
        let listed = aerie_store::privileges::standing_grants(store.pool())
            .await
            .unwrap();
        assert!(
            listed.is_empty(),
            "a mode must not write a grant: {listed:?}"
        );
        assert!(
            set_mode(store.pool(), "Ghost", "full").await.is_err(),
            "a mode names a bot that exists"
        );
        assert!(
            set_mode(store.pool(), "Aerie", "sometimes").await.is_err(),
            "two modes, no more"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_snapshot_reports_which_bots_answer_their_own_requests() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let _ = aerie_store::bots::default_bot(store.pool()).await.unwrap();
        set_mode(store.pool(), "Aerie", "full").await.unwrap();
        let body = snapshot(store.pool()).await.unwrap();
        assert_eq!(body["full_permissions"][0], "Aerie");
        set_mode(store.pool(), "Aerie", "ask").await.unwrap();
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
