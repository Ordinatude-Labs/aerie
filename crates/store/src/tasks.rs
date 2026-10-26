//! The task graph for multi-machine coordination.
//!
//! A task is one unit of work that an active machine can claim. A task can
//! have a parent, so a requester can split work into smaller pieces. A worker
//! never gets more power than the requester, because the store only moves a
//! task through its states. The policy layer decides what the task may do.
//!
//! # States
//!
//! ```text
//! pending -> claimed -> running -> done | failed | cancelled
//!                    \-> done | failed | cancelled
//! any non-terminal ---> cancelled
//! ```
//!
//! [`claim`] is one statement, so two machines cannot both take one task.
//! [`cascade_cancel`] stops a task and every descendant in one statement.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// The states that end a task. A task in one of these states never changes again.
const TERMINAL: [&str; 3] = ["done", "failed", "cancelled"];

/// One task in the graph.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    /// The task identifier.
    pub id: String,
    /// The parent task, when one exists.
    pub parent: Option<String>,
    /// The short title.
    pub title: String,
    /// The state name.
    pub state: String,
    /// The machine that claimed the task, when one did.
    pub machine: Option<String>,
    /// The result, when the task ended with one.
    pub result: Option<String>,
}

/// The columns that [`Task`] needs, in the order of [`task_from_row`].
const COLUMNS: &str = "id, parent_id, title, state, machine_id, result_json";

fn task_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Task> {
    Ok(Task {
        id: row.try_get("id")?,
        parent: row.try_get("parent_id")?,
        title: row.try_get("title")?,
        state: row.try_get("state")?,
        machine: row.try_get("machine_id")?,
        result: row.try_get("result_json")?,
    })
}

/// Returns the stored state of one task.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the task does not exist, and
/// [`AerieError::Storage`] when the query fails.
async fn stored_state(pool: &SqlitePool, id: &str) -> Result<String> {
    sqlx::query_scalar("SELECT state FROM tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("task {id}")))
}

/// Creates one pending task and returns its identifier.
///
/// The payload must be valid JSON. It is stored as text and never checked
/// again, so a bad payload cannot hide in the row.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the title is empty or the payload is
/// not JSON, and [`AerieError::Storage`] when the insert fails.
pub async fn create(
    pool: &SqlitePool,
    title: &str,
    parent: Option<&str>,
    requested_by: &str,
    payload_json: &str,
) -> Result<String> {
    if title.trim().is_empty() {
        return Err(AerieError::Invalid("a task needs a title".to_owned()));
    }
    serde_json::from_str::<serde_json::Value>(payload_json)
        .map_err(|e| AerieError::Invalid(format!("task payload: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO tasks (id, parent_id, title, state, machine_id, requested_by, payload_json, \
         result_json, created_at, updated_at) \
         VALUES (?, ?, ?, 'pending', NULL, ?, ?, NULL, ?, ?)",
    )
    .bind(&id)
    .bind(parent)
    .bind(title)
    .bind(requested_by)
    .bind(payload_json)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Claims one pending task for one active machine.
///
/// The state change and the machine allocation are one statement, so the
/// number of changed rows decides success. Two machines that claim the same
/// task cannot both win.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the machine does not exist,
/// [`AerieError::PolicyDenied`] when the machine is not active or the task is
/// not pending, and [`AerieError::Storage`] when the query fails.
pub async fn claim(pool: &SqlitePool, id: &str, machine_id: &str) -> Result<()> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM machines WHERE id = ?")
        .bind(machine_id)
        .fetch_optional(pool)
        .await?;
    let Some(status) = status else {
        return Err(AerieError::NotFound(format!("machine {machine_id}")));
    };
    if status != "active" {
        return Err(AerieError::PolicyDenied(format!(
            "machine {machine_id} is {status}; only an active machine can claim a task"
        )));
    }
    let result = sqlx::query(
        "UPDATE tasks SET state = 'claimed', machine_id = ?, updated_at = ? \
         WHERE id = ? AND state = 'pending'",
    )
    .bind(machine_id)
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        return Ok(());
    }
    let state = stored_state(pool, id).await?;
    Err(AerieError::PolicyDenied(format!(
        "task {id} is {state}; only a pending task can be claimed"
    )))
}

/// Marks one claimed task as running.
///
/// A second call on a running task succeeds, because a worker can report its
/// progress twice.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the task is not claimed or
/// running, [`AerieError::NotFound`] when the task does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn start(pool: &SqlitePool, id: &str) -> Result<()> {
    let result = sqlx::query(
        "UPDATE tasks SET state = 'running', updated_at = ? \
         WHERE id = ? AND state IN ('claimed', 'running')",
    )
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        return Ok(());
    }
    let state = stored_state(pool, id).await?;
    Err(AerieError::PolicyDenied(format!(
        "task {id} is {state}; only a claimed or running task can start"
    )))
}

/// Ends one task in a terminal state.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when `state` is not `done`, `failed`, or
/// `cancelled`, [`AerieError::PolicyDenied`] when the task is not claimed or
/// running, [`AerieError::NotFound`] when the task does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn finish(
    pool: &SqlitePool,
    id: &str,
    state: &str,
    result_json: Option<&str>,
) -> Result<()> {
    if !TERMINAL.contains(&state) {
        return Err(AerieError::Invalid(format!(
            "a task cannot finish as {state}; use done, failed, or cancelled"
        )));
    }
    if let Some(result) = result_json {
        serde_json::from_str::<serde_json::Value>(result)
            .map_err(|e| AerieError::Invalid(format!("task result: {e}")))?;
    }
    let result = sqlx::query(
        "UPDATE tasks SET state = ?, result_json = ?, updated_at = ? \
         WHERE id = ? AND state IN ('claimed', 'running')",
    )
    .bind(state)
    .bind(result_json)
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        return Ok(());
    }
    let stored = stored_state(pool, id).await?;
    Err(AerieError::PolicyDenied(format!(
        "task {id} is {stored}; only a claimed or running task can finish"
    )))
}

/// Returns one task.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the task does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &SqlitePool, id: &str) -> Result<Task> {
    let row = sqlx::query(&format!("SELECT {COLUMNS} FROM tasks WHERE id = ?"))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("task {id}")))?;
    task_from_row(&row)
}

/// Lists tasks, oldest first.
///
/// A `parent` of `None` lists every task. A `state` of `None` lists every
/// state.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(
    pool: &SqlitePool,
    parent: Option<&str>,
    state: Option<&str>,
) -> Result<Vec<Task>> {
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM tasks \
         WHERE (? IS NULL OR parent_id = ?) AND (? IS NULL OR state = ?) \
         ORDER BY created_at ASC, id ASC"
    ))
    .bind(parent)
    .bind(parent)
    .bind(state)
    .bind(state)
    .fetch_all(pool)
    .await?;
    rows.iter().map(task_from_row).collect()
}

/// Returns the direct children of one task, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn children(pool: &SqlitePool, id: &str) -> Result<Vec<Task>> {
    let rows = sqlx::query(&format!(
        "SELECT {COLUMNS} FROM tasks WHERE parent_id = ? ORDER BY created_at ASC, id ASC"
    ))
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(task_from_row).collect()
}

/// Cancels one task and every descendant that has not ended.
///
/// The recursive query and the update are one statement, so the graph cannot
/// change between the walk and the write. A task in a terminal state keeps its
/// state and does not count in the return value.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn cascade_cancel(pool: &SqlitePool, id: &str) -> Result<u64> {
    let result = sqlx::query(
        "WITH RECURSIVE sub (id) AS ( \
             SELECT id FROM tasks WHERE id = ? \
             UNION \
             SELECT child.id FROM tasks child JOIN sub ON child.parent_id = sub.id \
         ) \
         UPDATE tasks SET state = 'cancelled', updated_at = ? \
         WHERE id IN (SELECT id FROM sub) \
         AND state NOT IN ('done', 'failed', 'cancelled')",
    )
    .bind(id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> (Store, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        crate::test_support::insert_machine(store.pool(), "m-2").await;
        (store, owner.user_id.to_string())
    }

    async fn insert_machine_with_status(pool: &SqlitePool, id: &str, status: &str) {
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES (?, 'm', 'h', 'linux', 'x86_64', '0', ?, 0)",
        )
        .bind(id)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_task_survives_create_and_get() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        let task = get(store.pool(), &id).await.unwrap();
        assert_eq!(task.id, id);
        assert_eq!(task.title, "build");
        assert_eq!(task.state, "pending");
        assert_eq!(task.parent, None);
        assert_eq!(task.machine, None);
        assert_eq!(task.result, None);
    }

    #[tokio::test]
    async fn a_claim_has_one_owner() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        claim(store.pool(), &id, "m-1").await.unwrap();
        assert!(claim(store.pool(), &id, "m-2").await.is_err());
        assert_eq!(
            get(store.pool(), &id).await.unwrap().machine.as_deref(),
            Some("m-1")
        );
    }

    #[tokio::test]
    async fn a_machine_that_is_not_active_cannot_claim() {
        let (store, owner) = store().await;
        insert_machine_with_status(store.pool(), "m-3", "quarantined").await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        let error = claim(store.pool(), &id, "m-3").await.unwrap_err();
        assert!(matches!(error, AerieError::PolicyDenied(_)));
        assert!(error.to_string().contains("quarantined"));
        assert_eq!(get(store.pool(), &id).await.unwrap().state, "pending");
    }

    #[tokio::test]
    async fn a_pending_task_cannot_finish() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        assert!(finish(store.pool(), &id, "done", None).await.is_err());
        assert_eq!(get(store.pool(), &id).await.unwrap().state, "pending");
    }

    #[tokio::test]
    async fn a_cancel_reaches_children_and_grandchildren() {
        let (store, owner) = store().await;
        let root = create(store.pool(), "root", None, &owner, "{}")
            .await
            .unwrap();
        let done_child = create(store.pool(), "done child", Some(&root), &owner, "{}")
            .await
            .unwrap();
        let other_child = create(store.pool(), "other child", Some(&root), &owner, "{}")
            .await
            .unwrap();
        let grandchild = create(store.pool(), "grandchild", Some(&other_child), &owner, "{}")
            .await
            .unwrap();
        claim(store.pool(), &done_child, "m-1").await.unwrap();
        finish(store.pool(), &done_child, "done", Some(r#"{"ok":true}"#))
            .await
            .unwrap();
        claim(store.pool(), &grandchild, "m-1").await.unwrap();

        let count = cascade_cancel(store.pool(), &root).await.unwrap();

        assert_eq!(count, 3);
        assert_eq!(get(store.pool(), &root).await.unwrap().state, "cancelled");
        assert_eq!(
            get(store.pool(), &other_child).await.unwrap().state,
            "cancelled"
        );
        assert_eq!(
            get(store.pool(), &grandchild).await.unwrap().state,
            "cancelled"
        );
        let done = get(store.pool(), &done_child).await.unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(done.result.as_deref(), Some(r#"{"ok":true}"#));
    }

    #[tokio::test]
    async fn a_list_filters_by_parent_and_state() {
        let (store, owner) = store().await;
        let root = create(store.pool(), "root", None, &owner, "{}")
            .await
            .unwrap();
        let child = create(store.pool(), "child", Some(&root), &owner, "{}")
            .await
            .unwrap();
        let grandchild = create(store.pool(), "grandchild", Some(&child), &owner, "{}")
            .await
            .unwrap();

        assert_eq!(list(store.pool(), None, None).await.unwrap().len(), 3);
        let root_children = list(store.pool(), Some(&root), None).await.unwrap();
        assert_eq!(root_children.len(), 1);
        assert_eq!(root_children[0].id, child);
        assert_eq!(children(store.pool(), &child).await.unwrap().len(), 1);
        assert_eq!(children(store.pool(), &grandchild).await.unwrap().len(), 0);

        claim(store.pool(), &child, "m-1").await.unwrap();
        let pending = list(store.pool(), None, Some("pending")).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|task| task.state == "pending"));
        let claimed = list(store.pool(), None, Some("claimed")).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, child);
    }
}
