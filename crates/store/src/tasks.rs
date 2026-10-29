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
    sqlx::query_scalar("SELECT state FROM tasks WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("task {id}")))
}

/// What one reconcile pass did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reconcile {
    /// The tasks whose stored state no transition could explain, and which the
    /// pass restored to the last audited state.
    pub reverted: Vec<Reverted>,
    /// The tasks that carry a state with no audit row, so the pass could not
    /// tell an explained state from an unexplained one.
    pub unattributed: Vec<String>,
}

/// One task that the reconciler put back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reverted {
    /// The task identifier.
    pub id: String,
    /// The state that the row held and that nothing explained.
    pub found: String,
    /// The last state that the audit chain recorded.
    pub restored: String,
}

impl Reconcile {
    /// Returns true when the pass changed nothing and found nothing odd.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.reverted.is_empty() && self.unattributed.is_empty()
    }
}

/// Compares every task state with the audit chain and reverts an impossible one.
///
/// The audit chain is the record of what the hub wrote. A stored state that no
/// transition from the last audited state explains was written by something
/// else, and the row goes back to the audited state. A state that some
/// transition explains is left alone even when no audit row exists for it,
/// because the hub writes the row and the change in two steps and a crash
/// between them must not roll back work that a machine is doing.
///
/// A task with no audit row at all is reported and not changed, because the
/// pass has no recorded state to restore.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails, and
/// [`AerieError::Integrity`] when the audit chain does not verify.
pub async fn reconcile(pool: &SqlitePool) -> Result<Reconcile> {
    crate::audit::verify_chain(pool).await?;
    let tasks = sqlx::query("SELECT id, state FROM tasks ORDER BY id ASC")
        .fetch_all(pool)
        .await?;
    let mut report = Reconcile::default();
    for task in tasks {
        let id: String = task.try_get("id")?;
        let found: String = task.try_get("state")?;
        let Some(audited) = last_audited_state(pool, &id).await? else {
            report.unattributed.push(id);
            continue;
        };
        // A state is explained when it is the audited state itself or one that
        // a transition reaches. A terminal state has no successors, so the
        // equality test is not a shortcut: without it, every finished task
        // would look impossible and be reverted to itself.
        if found == audited || reachable(&audited).contains(&found.as_str()) {
            continue;
        }
        sqlx::query("UPDATE tasks SET state = $1, updated_at = $2 WHERE id = $3 AND state = $4")
            .bind(&audited)
            .bind(now_unix())
            .bind(&id)
            .bind(&found)
            .execute(pool)
            .await?;
        audit_state(pool, &id, &audited, "reconciler").await;
        report.reverted.push(Reverted {
            id,
            found,
            restored: audited,
        });
    }
    Ok(report)
}

/// Returns the last state that the audit chain recorded for one task.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
async fn last_audited_state(pool: &SqlitePool, id: &str) -> Result<Option<String>> {
    let row: Option<String> = sqlx::query_scalar(
        "SELECT detail_json FROM audit_events \
         WHERE action = 'task.state' AND detail_json LIKE $1 \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(format!("%\"task_id\":\"{id}\"%"))
    .fetch_optional(pool)
    .await?;
    let Some(detail) = row else {
        return Ok(None);
    };
    let value: serde_json::Value = serde_json::from_str(&detail)
        .map_err(|e| AerieError::Integrity(format!("task state audit row: {e}")))?;
    let state = value
        .get("state")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| AerieError::Integrity("a task state row has no state".to_owned()))?;
    Ok(Some(state.to_owned()))
}

/// The action name of a task state audit row.
const STATE_ACTION: &str = "task.state";

/// Writes one audit row for a state change.
///
/// The row holds the task identifier, the state it moved to, and the transition
/// number that the change was asked for. It never holds the title or the
/// result, so a task payload cannot leak into the audit chain.
async fn audit_state(pool: &SqlitePool, id: &str, state: &str, by: &str) {
    let detail = serde_json::json!({"task_id": id, "state": state, "by": by});
    // A failed audit write does not undo the state change, because the change
    // already committed. The reconciler reports a state with no row instead of
    // guessing, so the gap stays visible.
    let _ = crate::audit::append_audit(pool, None, None, STATE_ACTION, &detail).await;
}

/// Returns the states that a task can hold next, given where it is.
///
/// The table is the transition set in the module documentation, written out so
/// a reconciler can tell a state that some transition explains from one that
/// nothing explains. A pending task cannot reach `done` or `failed` without a
/// claim and a finish, so an edit that jumps there is not explained.
#[must_use]
pub fn reachable(state: &str) -> &'static [&'static str] {
    match state {
        "pending" => &["pending", "claimed", "cancelled"],
        "claimed" => &["claimed", "running", "done", "failed", "cancelled"],
        "running" => &["running", "done", "failed", "cancelled"],
        _ => &[],
    }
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
         VALUES ($1, $2, $3, 'pending', NULL, $4, $5, NULL, $6, $7)",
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
    // The creation row is the baseline that the reconciler reads. Without it a
    // task that was never claimed has no audited state, so a hand edit of its
    // row could not be told from the truth.
    audit_state(pool, &id, "pending", requested_by).await;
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
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM machines WHERE id = $1")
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
        "UPDATE tasks SET state = 'claimed', machine_id = $1, updated_at = $2 \
         WHERE id = $3 AND state = 'pending'",
    )
    .bind(machine_id)
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        audit_state(pool, id, "claimed", machine_id).await;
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
        "UPDATE tasks SET state = 'running', updated_at = $1 \
         WHERE id = $2 AND state IN ('claimed', 'running')",
    )
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        audit_state(pool, id, "running", "worker").await;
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
        "UPDATE tasks SET state = $1, result_json = $2, updated_at = $3 \
         WHERE id = $4 AND state IN ('claimed', 'running')",
    )
    .bind(state)
    .bind(result_json)
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        audit_state(pool, id, state, "worker").await;
        return Ok(());
    }
    let stored = stored_state(pool, id).await?;
    Err(AerieError::PolicyDenied(format!(
        "task {id} is {stored}; only a claimed or running task can finish"
    )))
}

/// Puts a claimed task back to pending, because no job was queued for it.
///
/// [`claim`] happens before the job is queued, so a refusal from the gate —
/// a missing approval, a hold, a quarantined machine — would otherwise leave the
/// task claimed with no job. A caller that retries a schedule would then add one
/// stranded task per attempt.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn release(pool: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE tasks SET state = 'pending', machine_id = NULL, updated_at = $1 \
         WHERE id = $2 AND state = 'claimed'",
    )
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ends a task that never reached a machine, and records why.
///
/// [`finish`] requires a claimed or running task, because a task that ended is
/// ended by the machine that ran it. A task that could not be dispatched has no
/// machine, so this is the only way to close it — and leaving it pending would
/// promise a run that will never happen.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the result is not JSON, and
/// [`AerieError::PolicyDenied`] when the task is not pending.
pub async fn refuse(pool: &SqlitePool, id: &str, result_json: &str) -> Result<()> {
    serde_json::from_str::<serde_json::Value>(result_json)
        .map_err(|e| AerieError::Invalid(format!("task result: {e}")))?;
    let result = sqlx::query(
        "UPDATE tasks SET state = 'failed', result_json = $1, updated_at = $2 \
         WHERE id = $3 AND state = 'pending'",
    )
    .bind(result_json)
    .bind(now_unix())
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 1 {
        audit_state(pool, id, "failed", "scheduler").await;
        return Ok(());
    }
    let stored = stored_state(pool, id).await?;
    Err(AerieError::PolicyDenied(format!(
        "task {id} is {stored}; only a pending task can be refused"
    )))
}

/// Returns one task.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the task does not exist, and
/// [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &SqlitePool, id: &str) -> Result<Task> {
    let row = sqlx::query(&format!("SELECT {COLUMNS} FROM tasks WHERE id = $1"))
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
         WHERE ($1 IS NULL OR parent_id = $2) AND ($3 IS NULL OR state = $4) \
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
        "SELECT {COLUMNS} FROM tasks WHERE parent_id = $1 ORDER BY created_at ASC, id ASC"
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
             SELECT id FROM tasks WHERE id = $1 \
             UNION \
             SELECT child.id FROM tasks child JOIN sub ON child.parent_id = sub.id \
         ) \
         UPDATE tasks SET state = 'cancelled', updated_at = $2 \
         WHERE id IN (SELECT id FROM sub) \
         AND state NOT IN ('done', 'failed', 'cancelled')",
    )
    .bind(id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    let changed = result.rows_affected();
    if changed > 0 {
        audit_state(pool, id, "cancelled", "cascade").await;
    }
    Ok(changed)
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
             VALUES ($1, 'm', 'h', 'linux', 'x86_64', '0', $2, 0)",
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

    #[tokio::test]
    async fn an_impossible_state_is_put_back() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        claim(store.pool(), &id, "m-1").await.unwrap();
        start(store.pool(), &id).await.unwrap();
        // A task that is running cannot go back to pending by any transition.
        sqlx::query("UPDATE tasks SET state = 'pending' WHERE id = $1")
            .bind(&id)
            .execute(store.pool())
            .await
            .unwrap();

        let report = reconcile(store.pool()).await.unwrap();
        assert_eq!(report.reverted.len(), 1, "{report:?}");
        assert_eq!(report.reverted[0].found, "pending");
        assert_eq!(report.reverted[0].restored, "running");
        assert_eq!(get(store.pool(), &id).await.unwrap().state, "running");

        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'task.state' \
             AND detail_json LIKE '%reconciler%'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(rows, 1, "a revert is recorded");
    }

    #[tokio::test]
    async fn an_explained_state_is_left_alone() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        claim(store.pool(), &id, "m-1").await.unwrap();
        start(store.pool(), &id).await.unwrap();
        finish(store.pool(), &id, "done", None).await.unwrap();

        let report = reconcile(store.pool()).await.unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(get(store.pool(), &id).await.unwrap().state, "done");
    }

    #[tokio::test]
    async fn a_terminal_state_is_not_reverted_to_itself() {
        let (store, owner) = store().await;
        for state in ["done", "failed"] {
            let id = create(store.pool(), "build", None, &owner, "{}")
                .await
                .unwrap();
            claim(store.pool(), &id, "m-1").await.unwrap();
            start(store.pool(), &id).await.unwrap();
            finish(store.pool(), &id, state, None).await.unwrap();
            let report = reconcile(store.pool()).await.unwrap();
            assert!(report.is_clean(), "{state}: {report:?}");
        }
    }

    #[tokio::test]
    async fn a_cancelled_task_is_explained() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        cascade_cancel(store.pool(), &id).await.unwrap();
        let report = reconcile(store.pool()).await.unwrap();
        assert!(report.is_clean(), "{report:?}");
    }

    #[tokio::test]
    async fn a_task_with_no_audit_row_is_reported_and_not_changed() {
        let (store, owner) = store().await;
        // A row written straight into the table has no audit row, which is the
        // shape that an older install has and that a hand insert makes. The
        // audit chain is append-only, so the test cannot remove a row.
        let id = "no-audit-row";
        sqlx::query(
            "INSERT INTO tasks (id, parent_id, title, state, machine_id, requested_by, \
             payload_json, result_json, created_at, updated_at) \
             VALUES ($1, NULL, 'build', 'done', NULL, $2, '{}', NULL, 0, 0)",
        )
        .bind(id)
        .bind(&owner)
        .execute(store.pool())
        .await
        .unwrap();

        let report = reconcile(store.pool()).await.unwrap();
        assert_eq!(report.unattributed, vec![id.to_owned()]);
        assert!(report.reverted.is_empty(), "{report:?}");
        assert_eq!(get(store.pool(), id).await.unwrap().state, "done");
    }

    #[tokio::test]
    async fn a_created_task_has_an_audited_baseline() {
        let (store, owner) = store().await;
        let id = create(store.pool(), "build", None, &owner, "{}")
            .await
            .unwrap();
        let report = reconcile(store.pool()).await.unwrap();
        assert!(report.is_clean(), "{report:?}");

        sqlx::query("UPDATE tasks SET state = 'done' WHERE id = $1")
            .bind(&id)
            .execute(store.pool())
            .await
            .unwrap();
        let last = last_audited_state(store.pool(), &id).await.unwrap();
        assert_eq!(last.as_deref(), Some("pending"), "the baseline row");
        let report = reconcile(store.pool()).await.unwrap();
        assert_eq!(report.reverted.len(), 1, "{report:?}");
        assert_eq!(report.reverted[0].restored, "pending");
        assert_eq!(get(store.pool(), &id).await.unwrap().state, "pending");
    }
}
