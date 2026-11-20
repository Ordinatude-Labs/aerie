//! Light, non-urgent work that may wait for a cheap model.
//!
//! A deferred task is text work: a title, a summary, a classification, a report draft. It never
//! performs a write and never carries an R2 or R3 action, which is why the queue is a store of
//! prompts and not a second kind of job. The scheduler decides *when* it is worth running; this
//! module holds the queue and its states.
//!
//! # States
//!
//! `queued` → `running` → `done` or `failed`. `cancelled` is a person taking it back before it
//! starts, and `promoted` is a person saying "do it now, interactively", which takes it out of the
//! queue and leaves the row for the record. A `running` row that the process lost is put back by
//! [`release`], so a restart does not strand work in a state nothing will move.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The states a deferred task may be in.
pub const STATES: [&str; 6] = [
    "queued",
    "running",
    "done",
    "failed",
    "cancelled",
    "promoted",
];

/// The deadline classes a task may carry.
pub const DEADLINES: [&str; 3] = ["none", "soon", "by_time"];

/// The most tasks the queue may hold, as backpressure.
pub const MAX_DEPTH: i64 = 200;

/// The longest prompt a task may carry.
pub const MAX_PROMPT: usize = 16 * 1024;

/// One deferred task.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    /// The identifier.
    pub id: String,
    /// What kind of light work it is, as a word the person chose.
    pub kind: String,
    /// The prompt. It is not written to the audit chain.
    pub prompt: String,
    /// `none`, `soon`, or `by_time`.
    pub deadline_class: String,
    /// The second it is due, for `by_time`.
    pub by_time: Option<i64>,
    /// The most it may cost, or zero for no ceiling.
    pub cost_ceiling_micros: i64,
    /// One of [`STATES`].
    pub state: String,
    /// The answer, when it is `done`.
    pub output: String,
    /// Why it failed.
    pub error: String,
    /// The provider that answered.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// The tokens it spent.
    pub tokens: i64,
    /// What it cost, in millionths of a dollar.
    pub cost_micros: i64,
    /// When it was queued.
    pub created_at: i64,
    /// When a runner claimed it.
    pub started_at: Option<i64>,
    /// When it reached a terminal state.
    pub finished_at: Option<i64>,
}

/// One task to queue.
#[derive(Clone, Debug)]
pub struct New<'a> {
    /// What kind of light work it is.
    pub kind: &'a str,
    /// The prompt.
    pub prompt: &'a str,
    /// `none`, `soon`, or `by_time`.
    pub deadline_class: &'a str,
    /// The second it is due, when the class is `by_time`.
    pub by_time: Option<i64>,
    /// The most it may cost, in millionths of a dollar, or zero.
    pub cost_ceiling_micros: i64,
}

/// The outcome of one run.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The answer.
    pub output: String,
    /// The provider that answered.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// Tokens spent.
    pub tokens: i64,
    /// Cost, in millionths of a dollar.
    pub cost_micros: i64,
}

fn row_to_task(row: &sqlx::any::AnyRow) -> Task {
    Task {
        id: row.get("id"),
        kind: row.get("kind"),
        prompt: row.get("prompt"),
        deadline_class: row.get("deadline_class"),
        by_time: row.get("by_time"),
        cost_ceiling_micros: row.get("cost_ceiling_micros"),
        state: row.get("state"),
        output: row.get("output"),
        error: row.get("error"),
        provider: row.get("provider"),
        model: row.get("model"),
        tokens: row.get("tokens"),
        cost_micros: row.get("cost_micros"),
        created_at: row.get("created_at"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
    }
}

/// Queues one task, refusing a queue that is already full.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank kind or prompt, an unknown deadline class, a
/// `by_time` with no time, a negative ceiling, or a prompt beyond [`MAX_PROMPT`];
/// [`AerieError::Busy`] when the queue holds [`MAX_DEPTH`] tasks; and [`AerieError::Storage`] when
/// the row cannot be written.
pub async fn enqueue(pool: &AnyPool, new: &New<'_>) -> Result<Task> {
    let kind = new.kind.trim();
    let prompt = new.prompt.trim();
    if kind.is_empty() || prompt.is_empty() {
        return Err(AerieError::Invalid(
            "a deferred task needs a kind and a prompt".to_owned(),
        ));
    }
    if prompt.chars().count() > MAX_PROMPT {
        return Err(AerieError::Invalid(format!(
            "a deferred prompt is at most {MAX_PROMPT} characters"
        )));
    }
    let deadline = new.deadline_class.trim();
    if !DEADLINES.contains(&deadline) {
        return Err(AerieError::Invalid(format!(
            "{deadline:?} is not a deadline class; use {}",
            DEADLINES.join(", ")
        )));
    }
    if deadline == "by_time" && new.by_time.is_none() {
        return Err(AerieError::Invalid(
            "a by_time task names the second it is due".to_owned(),
        ));
    }
    if new.cost_ceiling_micros < 0 {
        return Err(AerieError::Invalid(
            "a cost ceiling is not negative".to_owned(),
        ));
    }
    let depth: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM deferred_tasks WHERE state IN ('queued', 'running')",
    )
    .fetch_one(pool)
    .await?;
    if depth >= MAX_DEPTH {
        return Err(AerieError::Busy(format!(
            "the deferred queue holds {MAX_DEPTH} tasks; finish or cancel some before adding more"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO deferred_tasks (id, kind, prompt, deadline_class, by_time, \
         cost_ceiling_micros, state, created_at) VALUES ($1, $2, $3, $4, $5, $6, 'queued', $7)",
    )
    .bind(&id)
    .bind(kind)
    .bind(prompt)
    .bind(deadline)
    .bind(new.by_time)
    .bind(new.cost_ceiling_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    get(pool, &id).await
}

/// Returns one task.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when it is not there.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Task> {
    let row = sqlx::query("SELECT * FROM deferred_tasks WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the deferred task {id}")))?;
    Ok(row_to_task(&row))
}

/// Returns the queue, oldest first, optionally filtered to one state.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a state the schema does not hold.
pub async fn list(pool: &AnyPool, state: Option<&str>) -> Result<Vec<Task>> {
    let rows = match state {
        Some(state) => {
            if !STATES.contains(&state) {
                return Err(AerieError::Invalid(format!(
                    "{state:?} is not a state; use {}",
                    STATES.join(", ")
                )));
            }
            sqlx::query("SELECT * FROM deferred_tasks WHERE state = $1 ORDER BY created_at ASC")
                .bind(state)
                .fetch_all(pool)
                .await?
        }
        None => {
            sqlx::query("SELECT * FROM deferred_tasks ORDER BY created_at ASC")
                .fetch_all(pool)
                .await?
        }
    };
    Ok(rows.iter().map(row_to_task).collect())
}

/// Claims the oldest queued task that may run now, or `None`.
///
/// A `by_time` task that is not due yet is not eligible; the other classes are eligible whenever a
/// runner looks.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read or claimed.
pub async fn claim(pool: &AnyPool, now: i64) -> Result<Option<Task>> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM deferred_tasks WHERE state = 'queued' \
         AND (deadline_class != 'by_time' OR by_time IS NULL OR by_time <= $1) \
         ORDER BY created_at ASC LIMIT 1",
    )
    .bind(now)
    .fetch_optional(pool)
    .await?;
    let Some(id) = id else {
        return Ok(None);
    };
    let claimed = sqlx::query(
        "UPDATE deferred_tasks SET state = 'running', started_at = $2 WHERE id = $1 AND state = 'queued'",
    )
    .bind(&id)
    .bind(now)
    .execute(pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(None);
    }
    Ok(Some(get(pool, &id).await?))
}

/// Claims one named task that a person promoted, or returns `None` when it is not waiting.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or written.
pub async fn claim_one(pool: &AnyPool, id: &str, now: i64) -> Result<Option<Task>> {
    let claimed = sqlx::query(
        "UPDATE deferred_tasks SET state = 'running', started_at = $2 \
         WHERE id = $1 AND state = 'promoted'",
    )
    .bind(id.trim())
    .bind(now)
    .execute(pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(None);
    }
    get(pool, id.trim()).await.map(Some)
}

/// Puts a claimed task back in the queue, for a runner that found no model worth using.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn release(pool: &AnyPool, id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE deferred_tasks SET state = 'queued', started_at = NULL \
         WHERE id = $1 AND state = 'running'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Finishes a task with its answer and what it cost.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn finish(pool: &AnyPool, id: &str, outcome: &Outcome) -> Result<()> {
    sqlx::query(
        "UPDATE deferred_tasks SET state = 'done', output = $2, provider = $3, model = $4, \
         tokens = $5, cost_micros = $6, finished_at = $7 WHERE id = $1",
    )
    .bind(id)
    .bind(&outcome.output)
    .bind(&outcome.provider)
    .bind(&outcome.model)
    .bind(outcome.tokens)
    .bind(outcome.cost_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Marks a task failed with a sentence.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn fail(pool: &AnyPool, id: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE deferred_tasks SET state = 'failed', error = $2, finished_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(reason.trim())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Takes a queued task back. Returns whether it was still queued.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn cancel(pool: &AnyPool, id: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE deferred_tasks SET state = 'cancelled', finished_at = $2 \
         WHERE id = $1 AND state = 'queued'",
    )
    .bind(id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

/// Removes a queued task from the queue for interactive work. Returns whether it was queued.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn promote(pool: &AnyPool, id: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE deferred_tasks SET state = 'promoted', finished_at = $2 \
         WHERE id = $1 AND state = 'queued'",
    )
    .bind(id)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() > 0)
}

/// Deletes one task row. Returns whether it went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn remove(pool: &AnyPool, id: &str) -> Result<bool> {
    let result = sqlx::query("DELETE FROM deferred_tasks WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// What the queue spent in the window that started at `since`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn spend_since(pool: &AnyPool, since: i64) -> Result<i64> {
    let row = sqlx::query(
        "SELECT COALESCE(SUM(cost_micros), 0) AS cost_micros FROM deferred_tasks \
         WHERE finished_at >= $1",
    )
    .bind(since)
    .fetch_one(pool)
    .await?;
    Ok(row.get("cost_micros"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    fn new_prompt(prompt: &str) -> New<'_> {
        New {
            kind: "summary",
            prompt,
            deadline_class: "none",
            by_time: None,
            cost_ceiling_micros: 0,
        }
    }

    #[tokio::test]
    async fn a_task_is_queued_claimed_and_finished_once() {
        let store = store().await;
        let task = enqueue(store.pool(), &new_prompt("summarise this"))
            .await
            .unwrap();
        assert_eq!(task.state, "queued");
        let claimed = claim(store.pool(), now_unix()).await.unwrap().unwrap();
        assert_eq!(claimed.id, task.id);
        assert_eq!(claimed.state, "running");
        // A second claim finds nothing: the conditional update is what makes it once.
        assert!(claim(store.pool(), now_unix()).await.unwrap().is_none());
        finish(
            store.pool(),
            &task.id,
            &Outcome {
                output: "a summary".to_owned(),
                provider: "local".to_owned(),
                model: "small".to_owned(),
                tokens: 12,
                cost_micros: 3,
            },
        )
        .await
        .unwrap();
        let done = get(store.pool(), &task.id).await.unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(done.output, "a summary");
        assert_eq!(done.cost_micros, 3);
        assert_eq!(spend_since(store.pool(), 0).await.unwrap(), 3);
        store.close().await;
    }

    #[tokio::test]
    async fn a_by_time_task_waits_for_its_time_and_a_released_task_returns() {
        let store = store().await;
        let future = now_unix() + 3_600;
        let task = enqueue(
            store.pool(),
            &New {
                kind: "report",
                prompt: "write the weekly note",
                deadline_class: "by_time",
                by_time: Some(future),
                cost_ceiling_micros: 0,
            },
        )
        .await
        .unwrap();
        assert!(claim(store.pool(), now_unix()).await.unwrap().is_none());
        let claimed = claim(store.pool(), future).await.unwrap().unwrap();
        assert_eq!(claimed.id, task.id);
        release(store.pool(), &task.id).await.unwrap();
        assert_eq!(get(store.pool(), &task.id).await.unwrap().state, "queued");
        store.close().await;
    }

    #[tokio::test]
    async fn cancel_and_promote_only_take_a_queued_task_and_the_queue_has_a_bound() {
        let store = store().await;
        let task = enqueue(store.pool(), &new_prompt("one")).await.unwrap();
        assert!(cancel(store.pool(), &task.id).await.unwrap());
        assert!(!cancel(store.pool(), &task.id).await.unwrap());
        let second = enqueue(store.pool(), &new_prompt("two")).await.unwrap();
        assert!(promote(store.pool(), &second.id).await.unwrap());
        assert!(!promote(store.pool(), &second.id).await.unwrap());
        assert_eq!(
            list(store.pool(), Some("cancelled")).await.unwrap().len(),
            1
        );
        assert_eq!(list(store.pool(), Some("promoted")).await.unwrap().len(), 1);
        assert!(list(store.pool(), Some("nonsense")).await.is_err());

        let mut new = new_prompt("x");
        new.deadline_class = "by_time";
        assert!(enqueue(store.pool(), &new).await.is_err());
        let too_long = "x".repeat(MAX_PROMPT + 1);
        assert!(enqueue(store.pool(), &new_prompt(&too_long)).await.is_err());
        store.close().await;
    }
}
