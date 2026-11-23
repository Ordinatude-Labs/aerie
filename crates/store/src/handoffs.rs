//! Structured handoffs between bots, and the timeline a task reads as one story (§7.15).
//!
//! A handoff is not a message. It is what the receiving bot reads instead of the whole transcript:
//! the task, the scope, the current state, the files it touched, the commands it ran, the open
//! questions, the blockers, the one next action, and a reference to the conversation a person can
//! open for the rest. Recording one moves the owner on the board in the same act, so a handoff
//! without a reassignment and a reassignment without a reason cannot drift apart.
//!
//! The receiving bot is validated by the board's own rule: it must be in the task's squad. A
//! handoff to a bot that cannot own the task would be a record of a move that never happened.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One handoff between two bots.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Handoff {
    /// The identifier.
    pub id: String,
    /// The board task it is about.
    pub task: String,
    /// The bot that handed it over, as an identifier.
    pub from: String,
    /// The bot that received it, as an identifier.
    pub to: String,
    /// What the work is about.
    pub scope: String,
    /// The state the sender left, as a JSON object.
    pub state: serde_json::Value,
    /// The files it touched.
    pub files: Vec<String>,
    /// The commands it ran.
    pub commands: Vec<String>,
    /// What it could not decide.
    pub questions: Vec<String>,
    /// What is in the way.
    pub blockers: Vec<String>,
    /// The one thing the receiver should do first.
    pub next_action: String,
    /// The conversation or record that holds the rest.
    pub transcript_ref: String,
    /// When it was recorded.
    pub created_at: i64,
}

/// One handoff to record.
#[derive(Clone, Debug)]
pub struct NewHandoff<'a> {
    /// The board task.
    pub task: &'a str,
    /// The bot handing over, by name.
    pub from: &'a str,
    /// The bot receiving, by name.
    pub to: &'a str,
    /// What the work is about.
    pub scope: &'a str,
    /// The state the sender leaves, as a JSON object.
    pub state: serde_json::Value,
    /// The files it touched.
    pub files: &'a [String],
    /// The commands it ran.
    pub commands: &'a [String],
    /// What it could not decide.
    pub questions: &'a [String],
    /// What is in the way.
    pub blockers: &'a [String],
    /// The one thing the receiver should do first.
    pub next_action: &'a str,
    /// Where the rest is.
    pub transcript_ref: &'a str,
}

/// One event in a task's timeline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    /// When it happened, in Unix seconds.
    pub at: i64,
    /// `created`, `handoff`, `reassigned`, or `state`.
    pub kind: String,
    /// One line a person reads.
    pub detail: String,
}

/// Records one handoff and moves the task to the receiving bot.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a missing required field, a state that is not a JSON object,
/// the same bot on both sides, or a handoff to a bot outside the task's squad; [`AerieError::NotFound`]
/// when the task or a bot is not there; and [`AerieError::Storage`] when a row cannot be written.
/// An owner change that the board refuses leaves no handoff row behind.
pub async fn record(pool: &AnyPool, new: &NewHandoff<'_>) -> Result<String> {
    let from = crate::bots::resolve(pool, new.from).await?;
    let to = crate::bots::resolve(pool, new.to).await?;
    if from.id == to.id {
        return Err(AerieError::Invalid(
            "a handoff names two different bots".to_owned(),
        ));
    }
    let scope = required(new.scope, "scope")?;
    let next_action = required(new.next_action, "next action")?;
    let transcript_ref = required(new.transcript_ref, "transcript reference")?;
    if !new.state.is_object() {
        return Err(AerieError::Invalid(
            "a handoff state is a JSON object, not a scalar".to_owned(),
        ));
    }
    // The board decides whether the receiver may own this task, and a refusal is its own sentence.
    let task = crate::board::get(pool, new.task).await?;
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO bot_handoffs (id, task_id, from_bot_id, to_bot_id, scope, state_json, \
         files_json, commands_json, questions_json, blockers_json, next_action, transcript_ref, \
         created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(&id)
    .bind(&task.id)
    .bind(&from.id)
    .bind(&to.id)
    .bind(&scope)
    .bind(new.state.to_string())
    .bind(list_json(new.files))
    .bind(list_json(new.commands))
    .bind(list_json(new.questions))
    .bind(list_json(new.blockers))
    .bind(&next_action)
    .bind(&transcript_ref)
    .bind(now_unix())
    .execute(pool)
    .await?;
    let reason = format!("handoff: {next_action}");
    if let Err(error) = crate::board::assign(pool, &task.id, &to.name, &from.name, &reason).await {
        // The record and the move are one act. A move the board refuses must not leave a handoff
        // that says the task went somewhere it did not.
        let _ = sqlx::query("DELETE FROM bot_handoffs WHERE id = $1")
            .bind(&id)
            .execute(pool)
            .await;
        return Err(error);
    }
    Ok(id)
}

/// Returns every handoff of one task, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, task: &str) -> Result<Vec<Handoff>> {
    let rows = sqlx::query(
        "SELECT h.id, h.task_id, f.name AS from_name, t.name AS to_name, h.scope, h.state_json, \
                h.files_json, h.commands_json, h.questions_json, h.blockers_json, h.next_action, \
                h.transcript_ref, h.created_at FROM bot_handoffs h \
         JOIN bots f ON f.id = h.from_bot_id JOIN bots t ON t.id = h.to_bot_id \
         WHERE h.task_id = $1 ORDER BY h.created_at, h.id",
    )
    .bind(task)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_handoff).collect())
}

/// Returns the timeline of one task: what it is, every move, every handoff, and its state.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the task is not there, and [`AerieError::Storage`] when a
/// query fails.
pub async fn timeline(pool: &AnyPool, task: &str) -> Result<Vec<Event>> {
    let task = crate::board::get(pool, task).await?;
    let mut events = vec![Event {
        at: task.created_at,
        kind: "created".to_owned(),
        detail: format!("{} [{}]", task.title, task.priority),
    }];
    for moved in crate::board::history(pool, &task.id).await? {
        events.push(Event {
            at: moved.moved_at,
            kind: "reassigned".to_owned(),
            detail: format!(
                "{} → {} by {}: {}",
                if moved.from.is_empty() {
                    "unowned"
                } else {
                    &moved.from
                },
                moved.to,
                moved.moved_by,
                moved.reason
            ),
        });
    }
    for handoff in list(pool, &task.id).await? {
        events.push(Event {
            at: handoff.created_at,
            kind: "handoff".to_owned(),
            detail: format!(
                "{} → {} · {}\nnext: {}\nrest: {}",
                handoff.from,
                handoff.to,
                handoff.scope,
                handoff.next_action,
                handoff.transcript_ref
            ),
        });
    }
    events.sort_by_key(|event| event.at);
    events.push(Event {
        at: task.updated_at,
        kind: "state".to_owned(),
        detail: format!(
            "now {} · owner {}",
            task.state,
            if task.owner_name.is_empty() {
                "nobody"
            } else {
                &task.owner_name
            }
        ),
    });
    Ok(events)
}

fn required(value: &str, field: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a handoff needs a {field}; a record without it is one the receiver cannot act on"
        )));
    }
    Ok(value.to_owned())
}

fn list_json(values: &[String]) -> String {
    serde_json::to_string(values).unwrap_or_else(|_| "[]".to_owned())
}

fn row_to_handoff(row: &sqlx::any::AnyRow) -> Handoff {
    Handoff {
        id: row.get("id"),
        task: row.get("task_id"),
        from: row.get("from_name"),
        to: row.get("to_name"),
        scope: row.get("scope"),
        state: serde_json::from_str(&row.get::<String, _>("state_json"))
            .unwrap_or(serde_json::Value::Null),
        files: serde_json::from_str(&row.get::<String, _>("files_json")).unwrap_or_default(),
        commands: serde_json::from_str(&row.get::<String, _>("commands_json")).unwrap_or_default(),
        questions: serde_json::from_str(&row.get::<String, _>("questions_json"))
            .unwrap_or_default(),
        blockers: serde_json::from_str(&row.get::<String, _>("blockers_json")).unwrap_or_default(),
        next_action: row.get("next_action"),
        transcript_ref: row.get("transcript_ref"),
        created_at: row.get("created_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    /// A squad with a board, three bots, and one task owned by the first.
    async fn fixture() -> (Store, String, String, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let squad = crate::squads::add(store.pool(), &actor, "Lab")
            .await
            .unwrap();
        for name in ["planner", "builder"] {
            let bot = crate::bots::add(store.pool(), name, "", "").await.unwrap();
            crate::membership::join(store.pool(), &squad, &bot)
                .await
                .unwrap();
        }
        let outsider = crate::bots::add(store.pool(), "stranger", "", "")
            .await
            .unwrap();
        let board = crate::board::create_board(store.pool(), &squad, "work")
            .await
            .unwrap();
        let task =
            crate::board::add_task(store.pool(), &board, "ship the release", "cut it", "normal")
                .await
                .unwrap();
        crate::board::claim(store.pool(), &task, "planner")
            .await
            .unwrap();
        (store, task, outsider, board)
    }

    fn new<'a>(task: &'a str, from: &'a str, to: &'a str) -> NewHandoff<'a> {
        NewHandoff {
            task,
            from,
            to,
            scope: "the 1.0 release branch",
            state: serde_json::json!({"branch": "release/1.0", "cut": true}),
            files: &[],
            commands: &[],
            questions: &[],
            blockers: &[],
            next_action: "sign the tag",
            transcript_ref: "conversation-1",
        }
    }

    #[tokio::test]
    async fn a_handoff_is_a_record_a_move_and_a_timeline_event() {
        let (store, task, _outsider, _board) = fixture().await;
        let files = vec!["release.md".to_owned()];
        let commands = vec!["cargo test --all".to_owned()];
        let questions = vec!["who signs the tag?".to_owned()];
        let mut handoff = new(&task, "planner", "builder");
        handoff.files = &files;
        handoff.commands = &commands;
        handoff.questions = &questions;
        let id = record(store.pool(), &handoff).await.unwrap();
        let rows = list(store.pool(), &task).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].from, "planner");
        assert_eq!(rows[0].to, "builder");
        assert_eq!(rows[0].files, files);
        assert_eq!(rows[0].commands, commands);
        assert_eq!(rows[0].questions, questions);
        assert_eq!(rows[0].state["branch"], "release/1.0");
        let moved = crate::board::get(store.pool(), &task).await.unwrap();
        assert_eq!(moved.owner_name, "builder");
        let timeline = timeline(store.pool(), &task).await.unwrap();
        assert!(timeline.iter().any(|event| event.kind == "created"));
        assert!(timeline.iter().any(|event| event.kind == "reassigned"));
        assert!(timeline.iter().any(|event| event.kind == "handoff"));
        assert_eq!(timeline.last().unwrap().kind, "state");
        store.close().await;
    }

    #[tokio::test]
    async fn a_handoff_without_its_fields_or_to_a_stranger_is_refused_and_leaves_no_row() {
        let (store, task, _outsider, _board) = fixture().await;
        let mut missing = new(&task, "planner", "builder");
        missing.next_action = " ";
        assert!(record(store.pool(), &missing).await.is_err());
        let same = new(&task, "planner", "planner");
        assert!(record(store.pool(), &same).await.is_err());
        let stranger = new(&task, "planner", "stranger");
        assert!(
            record(store.pool(), &stranger).await.is_err(),
            "a bot outside the squad took the task"
        );
        assert!(list(store.pool(), &task).await.unwrap().is_empty());
        let still = crate::board::get(store.pool(), &task).await.unwrap();
        assert_eq!(
            still.owner_name, "planner",
            "a refused handoff moved the task"
        );
        store.close().await;
    }
}
