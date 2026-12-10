//! Typed work delegated to a cheaper model.
//!
//! A subtask is a **unit of text work**, not a job: it has a closed kind, no tools, a depth, a budget,
//! and an answer. The design's rules are here as code where the store can hold them — the kind is a
//! closed set, a third level is refused, more than eight running at once is refused, and a budget that
//! is not a number is refused — and the parts that need a model live in the hub's runner.
//!
//! # What a subtask cannot do
//!
//! It cannot write a file, start a job, approve anything, change policy, or delegate further. There is
//! no column for a tool subset and no executor: the runner calls a model with a prompt and stores the
//! answer.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The closed set of subtask kinds.
pub const KINDS: [&str; 8] = [
    "summarize",
    "classify",
    "extract",
    "draft",
    "review_short",
    "verify_format",
    "search_synthesize",
    "translate",
];

/// The most subtasks that may run at once.
pub const MAX_PARALLEL: i64 = 8;

/// The deepest a subtask may be: a parent at depth 0 may delegate depth 1, and depth 1 may delegate
/// depth 2. A depth-2 subtask may not delegate.
pub const MAX_DEPTH: i64 = 2;

/// The longest input a subtask may carry.
pub const MAX_INPUT: usize = 16 * 1024;

/// One subtask.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Subtask {
    /// The identifier.
    pub id: String,
    /// The conversation the parent work belongs to, when there is one.
    pub parent_conversation: Option<String>,
    /// The subtask that asked for this one, when there is one.
    pub parent_subtask: Option<String>,
    /// The machine whose agent ran the subtask's process, when it had one.
    pub machine_id: Option<String>,
    /// The job that carried the subtask's process, when it had one.
    pub job_id: Option<String>,
    /// The model the parent conversation was using when it delegated, when one was recorded.
    pub parent_model: String,
    /// One of [`KINDS`].
    pub kind: String,
    /// The provider that answered.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// The input the subtask was given.
    pub input: String,
    /// The JSON schema its answer must match, or empty for free text.
    pub output_schema: String,
    /// The answer, when it is `done`.
    pub output: String,
    /// `running`, `done`, or `failed`.
    pub status: String,
    /// Zero for work the person asked for, and one more than its parent otherwise.
    pub depth: i64,
    /// The most it may cost, or zero for no ceiling.
    pub budget_micros: i64,
    /// What it cost, in millionths of a dollar.
    pub cost_micros: i64,
    /// Tokens spent.
    pub tokens: i64,
    /// Why it failed.
    pub error: String,
    /// When it started.
    pub created_at: i64,
    /// When it finished.
    pub finished_at: Option<i64>,
}

/// One subtask to run.
#[derive(Clone, Debug)]
pub struct New<'a> {
    /// One of [`KINDS`].
    pub kind: &'a str,
    /// The input.
    pub input: &'a str,
    /// The JSON schema the answer must match, or `None` for free text.
    pub output_schema: Option<&'a str>,
    /// The parent conversation, when the work belongs to one.
    pub parent_conversation: Option<&'a str>,
    /// The parent subtask, when a subtask is delegating.
    pub parent_subtask: Option<&'a str>,
    /// The model the parent conversation was using, when it is known.
    pub parent_model: Option<&'a str>,
    /// The most it may cost, or zero.
    pub budget_micros: i64,
}

fn row_to_subtask(row: &sqlx::any::AnyRow) -> Subtask {
    Subtask {
        id: row.get("id"),
        parent_conversation: row.get("parent_conversation"),
        parent_subtask: row.get("parent_subtask"),
        machine_id: row.get("machine_id"),
        job_id: row.get("job_id"),
        parent_model: row.get("parent_model"),
        kind: row.get("kind"),
        provider: row.get("provider"),
        model: row.get("model"),
        input: row.get("input"),
        output_schema: row.get("output_schema"),
        output: row.get("output"),
        status: row.get("status"),
        depth: row.get("depth"),
        budget_micros: row.get("budget_micros"),
        cost_micros: row.get("cost_micros"),
        tokens: row.get("tokens"),
        error: row.get("error"),
        created_at: row.get("created_at"),
        finished_at: row.get("finished_at"),
    }
}

/// Starts one subtask, applying the kind, depth, parallelism, and budget rules.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a kind outside the closed set, a blank or oversized input, a
/// negative budget, or a parent subtask that does not exist; [`AerieError::PolicyDenied`] for a
/// parent already at [`MAX_DEPTH`]; [`AerieError::Busy`] when [`MAX_PARALLEL`] subtasks are running;
/// and [`AerieError::Storage`] when the row cannot be written.
pub async fn start(pool: &AnyPool, new: &New<'_>) -> Result<Subtask> {
    let kind = new.kind.trim();
    if !KINDS.contains(&kind) {
        return Err(AerieError::Invalid(format!(
            "{kind:?} is not a subtask kind; use {}",
            KINDS.join(", ")
        )));
    }
    let input = new.input.trim();
    if input.is_empty() {
        return Err(AerieError::Invalid("a subtask needs an input".to_owned()));
    }
    if input.chars().count() > MAX_INPUT {
        return Err(AerieError::Invalid(format!(
            "a subtask input is at most {MAX_INPUT} characters"
        )));
    }
    if new.budget_micros < 0 {
        return Err(AerieError::Invalid(
            "a subtask budget is not negative".to_owned(),
        ));
    }
    // A schema that is not JSON would make every answer a mismatch, which is a defect a person
    // should hear about when they queue the task rather than when it finishes.
    let output_schema = new.output_schema.unwrap_or_default().trim();
    if !output_schema.is_empty() {
        serde_json::from_str::<serde_json::Value>(output_schema).map_err(|error| {
            AerieError::Invalid(format!("the output schema is not JSON: {error}"))
        })?;
    }
    let depth = match new.parent_subtask {
        Some(parent) => {
            let parent = get(pool, parent).await?;
            if parent.depth >= MAX_DEPTH {
                return Err(AerieError::PolicyDenied(format!(
                    "the subtask {parent} is already at depth {MAX_DEPTH}; it cannot delegate further",
                    parent = parent.id
                )));
            }
            parent.depth + 1
        }
        None => 0,
    };
    let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM subtasks WHERE status = 'running'")
        .fetch_one(pool)
        .await?;
    if running >= MAX_PARALLEL {
        return Err(AerieError::Busy(format!(
            "{MAX_PARALLEL} subtasks are already running; wait for one to finish"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO subtasks (id, parent_conversation, parent_subtask, parent_model, kind, input, \
         output_schema, status, depth, budget_micros, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', $8, $9, $10)",
    )
    .bind(&id)
    .bind(new.parent_conversation)
    .bind(new.parent_subtask)
    .bind(new.parent_model.unwrap_or_default().trim())
    .bind(kind)
    .bind(input)
    .bind(output_schema)
    .bind(depth)
    .bind(new.budget_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    get(pool, &id).await
}

/// Returns one subtask.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when it is not there.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Subtask> {
    let row = sqlx::query("SELECT * FROM subtasks WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the subtask {id}")))?;
    Ok(row_to_subtask(&row))
}

/// Names the machine and job that carried a subtask's process.
///
/// A job-backed subtask is started before its job so the job can carry the subtask identifier.
/// This is the link once the job exists: the tree can name where the work ran, and the lease can
/// name the subtask that asked.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank machine or job, [`AerieError::NotFound`] when the
/// subtask is not there, and [`AerieError::Storage`] when the write fails.
pub async fn attach_job(pool: &AnyPool, id: &str, machine_id: &str, job_id: &str) -> Result<()> {
    if machine_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a subtask process needs the machine that runs it".to_owned(),
        ));
    }
    if job_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a subtask process needs the job that carries it".to_owned(),
        ));
    }
    let changed = sqlx::query("UPDATE subtasks SET machine_id = $2, job_id = $3 WHERE id = $1")
        .bind(id)
        .bind(machine_id)
        .bind(job_id)
        .execute(pool)
        .await?;
    if changed.rows_affected() == 0 {
        return Err(AerieError::NotFound(format!("the subtask {id}")));
    }
    Ok(())
}

/// Finishes one subtask with its answer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn finish(
    pool: &AnyPool,
    id: &str,
    provider: &str,
    model: &str,
    output: &str,
    tokens: i64,
    cost_micros: i64,
) -> Result<()> {
    sqlx::query(
        "UPDATE subtasks SET status = 'done', provider = $2, model = $3, output = $4, tokens = $5, \
         cost_micros = $6, finished_at = $7 WHERE id = $1",
    )
    .bind(id)
    .bind(provider)
    .bind(model)
    .bind(output)
    .bind(tokens)
    .bind(cost_micros)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Marks one subtask failed with a sentence.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn fail(pool: &AnyPool, id: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE subtasks SET status = 'failed', error = $2, finished_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(reason.trim())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the subtasks of one conversation, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool, parent_conversation: &str) -> Result<Vec<Subtask>> {
    let rows = sqlx::query(
        "SELECT * FROM subtasks WHERE parent_conversation = $1 ORDER BY created_at ASC, id ASC",
    )
    .bind(parent_conversation)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_subtask).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    fn new_input(input: &str) -> New<'_> {
        New {
            kind: "summarize",
            input,
            parent_conversation: Some("conversation"),
            parent_subtask: None,
            parent_model: None,
            budget_micros: 0,
            output_schema: None,
        }
    }

    #[tokio::test]
    async fn a_subtask_has_a_closed_kind_and_finishes_once() {
        let store = store().await;
        let task = start(store.pool(), &new_input("summarise this"))
            .await
            .unwrap();
        assert_eq!(task.status, "running");
        assert_eq!(task.depth, 0);
        finish(store.pool(), &task.id, "local", "small", "a summary", 12, 3)
            .await
            .unwrap();
        let done = get(store.pool(), &task.id).await.unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.output, "a summary");
        assert_eq!(done.cost_micros, 3);
        assert_eq!(list(store.pool(), "conversation").await.unwrap().len(), 1);

        let mut bad = new_input("x");
        bad.kind = "write_the_production_config";
        assert!(start(store.pool(), &bad).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn depth_stops_at_two_and_parallelism_stops_at_eight() {
        let store = store().await;
        let parent = start(store.pool(), &new_input("one")).await.unwrap();
        finish(store.pool(), &parent.id, "p", "m", "done", 0, 0)
            .await
            .unwrap();
        let mut child = new_input("two");
        child.parent_subtask = Some(&parent.id);
        let child = start(store.pool(), &child).await.unwrap();
        assert_eq!(child.depth, 1);
        finish(store.pool(), &child.id, "p", "m", "done", 0, 0)
            .await
            .unwrap();
        let mut grandchild = new_input("three");
        grandchild.parent_subtask = Some(&child.id);
        let grandchild = start(store.pool(), &grandchild).await.unwrap();
        assert_eq!(grandchild.depth, 2);
        finish(store.pool(), &grandchild.id, "p", "m", "done", 0, 0)
            .await
            .unwrap();
        let mut too_deep = new_input("four");
        too_deep.parent_subtask = Some(&grandchild.id);
        assert!(start(store.pool(), &too_deep).await.is_err(), "max depth 2");

        // Eight running at once is the bound; the ninth is busy.
        for index in 0..MAX_PARALLEL {
            let conversation = format!("c{index}");
            let mut task = new_input("work");
            task.kind = "classify";
            task.parent_conversation = Some(&conversation);
            start(store.pool(), &task).await.unwrap();
        }
        let mut ninth = new_input("work");
        ninth.parent_conversation = Some("nine");
        assert!(start(store.pool(), &ninth).await.is_err(), "max parallel 8");
        store.close().await;
    }

    #[tokio::test]
    async fn a_subtask_names_the_machine_and_job_that_carried_its_process() {
        let store = store().await;
        let task = start(store.pool(), &new_input("summarise this"))
            .await
            .unwrap();
        assert!(task.machine_id.is_none());
        assert!(task.job_id.is_none());
        attach_job(store.pool(), &task.id, "machine-1", "job-1")
            .await
            .unwrap();
        let held = get(store.pool(), &task.id).await.unwrap();
        assert_eq!(held.machine_id.as_deref(), Some("machine-1"));
        assert_eq!(held.job_id.as_deref(), Some("job-1"));
        // The link is not a blank string, and an unknown subtask is not silently written.
        assert!(
            attach_job(store.pool(), &task.id, " ", "job-1")
                .await
                .is_err()
        );
        assert!(
            attach_job(store.pool(), "nobody", "machine-1", "job-1")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_parent_and_a_blank_input_are_refused() {
        let store = store().await;
        let mut unknown = new_input("x");
        unknown.parent_subtask = Some("nobody");
        assert!(start(store.pool(), &unknown).await.is_err());
        assert!(start(store.pool(), &new_input("   ")).await.is_err());
        let mut negative = new_input("x");
        negative.budget_micros = -1;
        assert!(start(store.pool(), &negative).await.is_err());
        let mut malformed = new_input("x");
        malformed.output_schema = Some("{not json");
        assert!(start(store.pool(), &malformed).await.is_err());
        store.close().await;
    }
}
