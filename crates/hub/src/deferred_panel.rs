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

/// Reads every task, newest first, with the configured paid-work window.
async fn list(pool: &AnyPool) -> HttpAnswer {
    let window = match aerie_store::settings::deferred_window(pool).await {
        Ok(window) => window,
        Err(error) => return crate::collaboration::store_refusal(&error),
    };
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
                "window": window.as_ref().map(aerie_store::settings::DeferredWindow::to_json),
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
    #[serde(default)]
    window: String,
    #[serde(default)]
    timezone: String,
}

/// Applies one enqueue, promote, cancel, remove, or window change, then reads the queue back.
async fn change(pool: &AnyPool, data_dir: Option<&std::path::Path>, body: &[u8]) -> HttpAnswer {
    let Ok(change) = serde_json::from_slice::<Change>(body) else {
        return crate::collaboration::refusal(
            ApiErrorCode::InvalidRequest,
            "the body is not a deferred change: it needs an action",
        );
    };
    if let Err(answer) = apply_change(pool, data_dir, &change).await {
        return answer;
    }
    let detail = change_detail(&change);
    if let Err(error) =
        aerie_store::append_audit(pool, None, None, "deferred.changed", &detail).await
    {
        tracing::warn!(%error, "a deferred change could not be audited");
    }
    list(pool).await
}

/// Runs the one change the body names.
async fn apply_change(
    pool: &AnyPool,
    data_dir: Option<&std::path::Path>,
    change: &Change,
) -> Result<(), HttpAnswer> {
    match change.action.trim() {
        "enqueue" => enqueue_task(pool, change).await,
        "promote" => promote_task(pool, data_dir, change).await,
        "cancel" => cancel_or_remove(pool, change, false).await,
        "remove" => cancel_or_remove(pool, change, true).await,
        "window" => set_window(pool, &change.window, &change.timezone).await,
        other => Err(crate::collaboration::refusal(
            ApiErrorCode::InvalidRequest,
            format!("{other:?} is not enqueue, promote, cancel, remove, or window"),
        )),
    }
}

/// Queues one task, refusing with the store's sentence.
async fn enqueue_task(pool: &AnyPool, change: &Change) -> Result<(), HttpAnswer> {
    let deadline = if change.deadline_class.trim().is_empty() {
        "none"
    } else {
        change.deadline_class.trim()
    };
    aerie_store::deferred::enqueue(
        pool,
        &aerie_store::deferred::New {
            kind: change.kind.trim(),
            prompt: change.prompt.trim(),
            deadline_class: deadline,
            by_time: change.by_time,
            cost_ceiling_micros: change.cost_ceiling_micros,
        },
    )
    .await
    .map(|_| ())
    .map_err(|error| crate::collaboration::store_refusal(&error))
}

/// Promotes one task and runs it when the hub has a data directory.
async fn promote_task(
    pool: &AnyPool,
    data_dir: Option<&std::path::Path>,
    change: &Change,
) -> Result<(), HttpAnswer> {
    match aerie_store::deferred::promote(pool, change.id.trim()).await {
        Ok(true) => {}
        Ok(false) => {
            return Err(crate::collaboration::refusal(
                ApiErrorCode::InvalidRequest,
                "that task is not waiting in the queue",
            ));
        }
        Err(error) => return Err(crate::collaboration::store_refusal(&error)),
    }
    let Some(data_dir) = data_dir else {
        return Err(crate::collaboration::refusal(
            ApiErrorCode::NotFound,
            "this hub has no data directory, so a promoted task cannot be run now",
        ));
    };
    crate::deferred::run_promoted(pool, data_dir, change.id.trim())
        .await
        .map(|_| ())
        .map_err(|error| crate::collaboration::store_refusal(&error))
}

/// Cancels or removes one task.
async fn cancel_or_remove(pool: &AnyPool, change: &Change, remove: bool) -> Result<(), HttpAnswer> {
    let result = if remove {
        aerie_store::deferred::remove(pool, change.id.trim()).await
    } else {
        aerie_store::deferred::cancel(pool, change.id.trim()).await
    };
    result
        .map(|_| ())
        .map_err(|error| crate::collaboration::store_refusal(&error))
}

/// Saves or clears the configured paid-work window, refusing an invalid one in the hub's words.
async fn set_window(pool: &AnyPool, window: &str, timezone: &str) -> Result<(), HttpAnswer> {
    let parsed = if window.trim().is_empty() {
        None
    } else {
        match aerie_store::settings::DeferredWindow::parse(window, timezone) {
            Ok(window) => Some(window),
            Err(error) => {
                return Err(crate::collaboration::refusal(
                    ApiErrorCode::InvalidRequest,
                    error.message(),
                ));
            }
        }
    };
    aerie_store::settings::set_deferred_window(pool, parsed.as_ref())
        .await
        .map_err(|error| crate::collaboration::store_refusal(&error))
}

/// The audit detail of one deferred change; the window action names its hours and zone.
fn change_detail(change: &Change) -> serde_json::Value {
    let mut detail = serde_json::json!({
        "action": change.action.trim(),
        "task": change.id.trim(),
        "kind": change.kind.trim(),
        "at": now_unix(),
    });
    if change.action.trim() == "window"
        && let Some(object) = detail.as_object_mut()
    {
        object.insert(
            "window".to_owned(),
            serde_json::Value::String(change.window.trim().to_owned()),
        );
        object.insert(
            "timezone".to_owned(),
            serde_json::Value::String(change.timezone.trim().to_owned()),
        );
    }
    detail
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
    async fn the_paid_work_window_is_set_cleared_and_refused_when_invalid() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let initial = answer(store.pool(), None, "GET", b"", loopback()).await;
        assert_eq!(initial.status, 200);
        assert_eq!(initial.body["window"], serde_json::Value::Null);

        let saved = answer(
            store.pool(),
            None,
            "POST",
            br#"{"action":"window","window":"22:00-07:00","timezone":"Europe/London"}"#,
            loopback(),
        )
        .await;
        assert_eq!(saved.status, 200, "{:?}", saved.body);
        assert_eq!(saved.body["window"]["start"], 22 * 60);
        assert_eq!(saved.body["window"]["end"], 7 * 60);
        assert_eq!(saved.body["window"]["timezone"], "Europe/London");

        let refused = answer(
            store.pool(),
            None,
            "POST",
            br#"{"action":"window","window":"22:00-22:00","timezone":"UTC"}"#,
            loopback(),
        )
        .await;
        assert_eq!(refused.status, 400);
        assert!(
            refused.body.to_string().contains("covers nothing"),
            "{:?}",
            refused.body
        );
        let still = answer(store.pool(), None, "GET", b"", loopback()).await;
        assert_eq!(still.body["window"]["timezone"], "Europe/London");

        let cleared = answer(
            store.pool(),
            None,
            "POST",
            br#"{"action":"window","window":"","timezone":""}"#,
            loopback(),
        )
        .await;
        assert_eq!(cleared.status, 200, "{:?}", cleared.body);
        assert_eq!(cleared.body["window"], serde_json::Value::Null);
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
