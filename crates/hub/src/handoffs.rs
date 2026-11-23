//! The handoff route: the record a bot leaves, and the timeline a task reads as one story (§7.15).
//!
//! A handoff is loopback to the window and command line because it moves a board task, and the board
//! is an installation surface (ADR 0037). A bot calls the same store function through its tool; this
//! route is what a person uses to read the record and to correct a move by hand.
//!
//! The timeline is assembled from the task's own fields, the board's reassignment rows, and the
//! handoff records, in time order. It is a read: nothing here changes a task except recording a
//! handoff, and that succeeds only when the board accepts the new owner.

use std::net::SocketAddr;

use aerie_core::AerieError;
use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads and records handoffs.
pub const PATH: &str = "/handoffs";

/// Answers a handoff read or one record, then reads the task back.
pub async fn answer(
    pool: &AnyPool,
    method: &str,
    target: &str,
    body: &[u8],
    peer: SocketAddr,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window reads handoffs from the machine the hub runs on",
        );
    }
    match method {
        "GET" => {
            let query = target
                .split_once('?')
                .map(|(_, query)| query)
                .unwrap_or_default();
            let Some(task) = query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(name, _)| *name == "task")
                .map(|(_, value)| crate::api::decode_query(value))
                .filter(|value| !value.trim().is_empty())
            else {
                return crate::collaboration::refusal(
                    ApiErrorCode::InvalidRequest,
                    "a handoff read names a task",
                );
            };
            read(pool, task.trim()).await
        }
        "POST" => match record(pool, body).await {
            Ok(task) => read(pool, &task).await,
            Err(error) => crate::collaboration::store_refusal(&error),
        },
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for handoffs, not {other}"),
        ),
    }
}

/// One handoff as the window sends it.
#[derive(serde::Deserialize)]
struct Record {
    task: String,
    from: String,
    to: String,
    #[serde(default)]
    scope: String,
    #[serde(default = "empty_object")]
    state: serde_json::Value,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    questions: Vec<String>,
    #[serde(default)]
    blockers: Vec<String>,
    #[serde(default)]
    next_action: String,
    #[serde(default)]
    transcript_ref: String,
}

fn empty_object() -> serde_json::Value {
    serde_json::json!({})
}

/// Records one handoff and returns the task it names.
async fn record(pool: &AnyPool, body: &[u8]) -> aerie_core::Result<String> {
    let request = serde_json::from_slice::<Record>(body)
        .map_err(|_| AerieError::Invalid("the body is not a handoff".to_owned()))?;
    let id = aerie_store::handoffs::record(
        pool,
        &aerie_store::handoffs::NewHandoff {
            task: request.task.trim(),
            from: request.from.trim(),
            to: request.to.trim(),
            scope: &request.scope,
            state: request.state,
            files: &request.files,
            commands: &request.commands,
            questions: &request.questions,
            blockers: &request.blockers,
            next_action: &request.next_action,
            transcript_ref: &request.transcript_ref,
        },
    )
    .await?;
    if let Err(error) = aerie_store::append_audit(
        pool,
        None,
        None,
        "handoff.recorded",
        &serde_json::json!({
            "handoff": id,
            "task": request.task.trim(),
            "from": request.from.trim(),
            "to": request.to.trim(),
        }),
    )
    .await
    {
        tracing::warn!(%error, "a handoff could not be audited");
    }
    Ok(request.task.trim().to_owned())
}

/// The handoffs of one task and its timeline.
async fn read(pool: &AnyPool, task: &str) -> HttpAnswer {
    let handoffs = match aerie_store::handoffs::list(pool, task).await {
        Ok(handoffs) => handoffs,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
    let timeline = match aerie_store::handoffs::timeline(pool, task).await {
        Ok(timeline) => timeline,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
    HttpAnswer {
        status: 200,
        body: serde_json::json!({
            "task": task,
            "handoffs": handoffs.iter().map(|handoff| serde_json::json!({
                "id": handoff.id,
                "from": handoff.from,
                "to": handoff.to,
                "scope": handoff.scope,
                "state": handoff.state,
                "files": handoff.files,
                "commands": handoff.commands,
                "questions": handoff.questions,
                "blockers": handoff.blockers,
                "next_action": handoff.next_action,
                "transcript_ref": handoff.transcript_ref,
                "created_at": handoff.created_at,
            })).collect::<Vec<_>>(),
            "timeline": timeline.iter().map(|event| serde_json::json!({
                "at": event.at,
                "kind": event.kind,
                "detail": event.detail,
            })).collect::<Vec<_>>(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41239".parse().unwrap()
    }

    async fn fixture() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let squad = aerie_store::squads::add(store.pool(), &actor, "Lab")
            .await
            .unwrap();
        for name in ["planner", "builder"] {
            let bot = aerie_store::bots::add(store.pool(), name, "", "")
                .await
                .unwrap();
            aerie_store::membership::join(store.pool(), &squad, &bot)
                .await
                .unwrap();
        }
        let board = aerie_store::board::create_board(store.pool(), &squad, "work")
            .await
            .unwrap();
        let task = aerie_store::board::add_task(
            store.pool(),
            &board,
            "ship the release",
            "cut it",
            "normal",
        )
        .await
        .unwrap();
        aerie_store::board::claim(store.pool(), &task, "planner")
            .await
            .unwrap();
        (store, task)
    }

    #[tokio::test]
    async fn a_recorded_handoff_is_read_back_with_its_timeline() {
        let (store, task) = fixture().await;
        let body = serde_json::json!({
            "task": task,
            "from": "planner",
            "to": "builder",
            "scope": "the 1.0 branch",
            "state": {"cut": true},
            "files": ["release.md"],
            "commands": ["cargo test --all"],
            "questions": [],
            "blockers": [],
            "next_action": "sign the tag",
            "transcript_ref": "conversation-1"
        })
        .to_string();
        let made = answer(store.pool(), "POST", PATH, body.as_bytes(), loopback()).await;
        assert_eq!(made.status, 200, "{:?}", made.body);
        assert_eq!(made.body["handoffs"].as_array().unwrap().len(), 1);
        assert_eq!(made.body["handoffs"][0]["to"], "builder");
        assert!(
            made.body["timeline"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["kind"] == "handoff")
        );

        let read = answer(
            store.pool(),
            "GET",
            &format!("{PATH}?task={task}"),
            b"",
            loopback(),
        )
        .await;
        assert_eq!(read.status, 200);
        assert_eq!(read.body["task"], task);
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_without_a_task_or_a_record_missing_its_fields_is_refused() {
        let (store, task) = fixture().await;
        assert_eq!(
            answer(store.pool(), "GET", PATH, b"", loopback())
                .await
                .status,
            400
        );
        let body = serde_json::json!({
            "task": task,
            "from": "planner",
            "to": "builder",
            "scope": "the branch",
            "next_action": "",
            "transcript_ref": ""
        })
        .to_string();
        assert_eq!(
            answer(store.pool(), "POST", PATH, body.as_bytes(), loopback())
                .await
                .status,
            400
        );
        store.close().await;
    }
}
