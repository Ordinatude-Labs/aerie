//! The deferred queue in the window: what is waiting, and one person's change to it (§7.49.306).
//!
//! The runner beside the scheduler decides when a task is worth a paid route; this is the surface
//! where a person reads the queue and, when they want the answer now, promotes a task so the runner
//! runs it without the cheap-route condition. The ceiling still applies, because a promotion is not
//! permission to spend more than the task allowed.
//!
//! The prompt is the owner's own text and the route is loopback, so the read shows it. Nothing here
//! reaches a provider by itself: promotion calls the same runner the minute loop does.

use std::net::SocketAddr;

use aerie_core::now_unix;
use aerie_openai_api::ApiErrorCode;
use sqlx::AnyPool;

use crate::admin_api::Answer as HttpAnswer;

/// The path that reads and changes the deferred queue.
pub const PATH: &str = "/window/deferred";

/// Answers a deferred read or one change.
pub async fn answer(
    pool: &AnyPool,
    data_dir: Option<&std::path::Path>,
    method: &str,
    body: &[u8],
    peer: SocketAddr,
) -> HttpAnswer {
    if !peer.ip().is_loopback() {
        return crate::collaboration::refusal(
            ApiErrorCode::PolicyDenied,
            "the window reads the deferred queue from the machine the hub runs on",
        );
    }
    match method {
        "GET" => list(pool).await,
        "POST" => change(pool, data_dir, body).await,
        other => crate::collaboration::refusal(
            ApiErrorCode::MethodNotAllowed,
            format!("use GET or POST for the deferred queue, not {other}"),
        ),
    }
}

/// Reads every task, newest first.
async fn list(pool: &AnyPool) -> HttpAnswer {
    match aerie_store::deferred::list(pool, None).await {
        Ok(tasks) => HttpAnswer {
            status: 200,
            body: serde_json::json!({
                "tasks": tasks.iter().map(|task| serde_json::json!({
                    "id": task.id,
                    "kind": task.kind,
                    "prompt": task.prompt,
                    "deadline_class": task.deadline_class,
                    "by_time": task.by_time,
                    "cost_ceiling_micros": task.cost_ceiling_micros,
                    "state": task.state,
                    "output": task.output,
                    "error": task.error,
                    "provider": task.provider,
                    "model": task.model,
                    "tokens": task.tokens,
                    "cost_micros": task.cost_micros,
                    "created_at": task.created_at,
                    "started_at": task.started_at,
                    "finished_at": task.finished_at,
                })).collect::<Vec<_>>(),
                "states": aerie_store::deferred::STATES,
                "deadline_classes": ["none", "soon", "by_time"],
            }),
        },
        Err(error) => crate::collaboration::store_refusal(&error),
    }
}

/// One change to the queue.
#[derive(serde::Deserialize)]
struct Change {
    action: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    deadline_class: String,
    #[serde(default)]
    by_time: Option<i64>,
    #[serde(default)]
    cost_ceiling_micros: i64,
}

/// Applies one enqueue, promote, cancel, or remove, then reads the queue back.
async fn change(pool: &AnyPool, data_dir: Option<&std::path::Path>, body: &[u8]) -> HttpAnswer {
    let Ok(change) = serde_json::from_slice::<Change>(body) else {
        return crate::collaboration::refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a deferred change: it needs an action",
        );
    };
    match change.action.trim() {
        "enqueue" => {
            let deadline = if change.deadline_class.trim().is_empty() {
                "none"
            } else {
                change.deadline_class.trim()
            };
            let queued = aerie_store::deferred::enqueue(
                pool,
                &aerie_store::deferred::New {
                    kind: change.kind.trim(),
                    prompt: change.prompt.trim(),
                    deadline_class: deadline,
                    by_time: change.by_time,
                    cost_ceiling_micros: change.cost_ceiling_micros,
                },
            )
            .await;
            if let Err(error) = queued {
                return crate::collaboration::store_refusal(&error);
            }
        }
        "promote" => {
            match aerie_store::deferred::promote(pool, change.id.trim()).await {
                Ok(true) => {}
                Ok(false) => {
                    return crate::collaboration::refusal(
                        ApiErrorCode::InvalidRequest,
                        "that task is not waiting in the queue",
                    );
                }
                Err(error) => return crate::collaboration::store_refusal(&error),
            }
            let Some(data_dir) = data_dir else {
                // The row stays promoted; the minute loop will not run it, so say what is missing.
                return crate::collaboration::refusal(
                    ApiErrorCode::NotFound,
                    "this hub has no data directory, so a promoted task cannot be run now",
                );
            };
            if let Err(error) =
                crate::deferred::run_promoted(pool, data_dir, change.id.trim()).await
            {
                return crate::collaboration::store_refusal(&error);
            }
        }
        "cancel" => {
            if let Err(error) = aerie_store::deferred::cancel(pool, change.id.trim()).await {
                return crate::collaboration::store_refusal(&error);
            }
        }
        "remove" => {
            if let Err(error) = aerie_store::deferred::remove(pool, change.id.trim()).await {
                return crate::collaboration::store_refusal(&error);
            }
        }
        other => {
            return crate::collaboration::refusal(
                ApiErrorCode::InvalidRequest,
                format!("{other:?} is not enqueue, promote, cancel, or remove"),
            );
        }
    }
    if let Err(error) = aerie_store::append_audit(
        pool,
        None,
        None,
        "deferred.changed",
        &serde_json::json!({
            "action": change.action.trim(),
            "task": change.id.trim(),
            "kind": change.kind.trim(),
            "at": now_unix(),
        }),
    )
    .await
    {
        tracing::warn!(%error, "a deferred change could not be audited");
    }
    list(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    fn loopback() -> SocketAddr {
        "127.0.0.1:41238".parse().unwrap()
    }

    #[tokio::test]
    async fn a_queued_task_is_listed_cancelled_and_removed() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let added = answer(
            store.pool(),
            None,
            "POST",
            br#"{"action":"enqueue","kind":"summary","prompt":"summarise the changelog","deadline_class":"none","cost_ceiling_micros":1000}"#,
            loopback(),
        )
        .await;
        assert_eq!(added.status, 200, "{:?}", added.body);
        let tasks = added.body["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["state"], "queued");
        let id = tasks[0]["id"].as_str().unwrap().to_owned();

        let cancelled = answer(
            store.pool(),
            None,
            "POST",
            format!(r#"{{"action":"cancel","id":"{id}"}}"#).as_bytes(),
            loopback(),
        )
        .await;
        assert_eq!(cancelled.body["tasks"][0]["state"], "cancelled");

        let removed = answer(
            store.pool(),
            None,
            "POST",
            format!(r#"{{"action":"remove","id":"{id}"}}"#).as_bytes(),
            loopback(),
        )
        .await;
        assert_eq!(removed.body["tasks"].as_array().unwrap().len(), 0);
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_peer_and_a_promote_without_a_data_directory_are_refused() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let remote: SocketAddr = "10.0.0.5:41238".parse().unwrap();
        assert_eq!(
            answer(store.pool(), None, "GET", b"", remote).await.status,
            403
        );
        let queued = aerie_store::deferred::enqueue(
            store.pool(),
            &aerie_store::deferred::New {
                kind: "summary",
                prompt: "summarise",
                deadline_class: "none",
                by_time: None,
                cost_ceiling_micros: 1000,
            },
        )
        .await
        .unwrap();
        let refused = answer(
            store.pool(),
            None,
            "POST",
            format!(r#"{{"action":"promote","id":"{}"}}"#, queued.id).as_bytes(),
            loopback(),
        )
        .await;
        assert_eq!(refused.status, 404);
        store.close().await;
    }
}
