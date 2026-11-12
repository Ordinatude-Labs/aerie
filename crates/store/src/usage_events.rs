//! The usage ledger: one row per model call, and the aggregates the dashboard and hub read.
//!
//! A number that appears in two places is one query, not two calculations. The hourly strip in the
//! hub, the dashboard's KPI card, and the per-task badge all read [`totals`], [`by_hour`], and
//! [`for_run`] over this table.
//!
//! # What a row is
//!
//! One row is one model call. It is written when the call finishes, or written at start as
//! `running` with the caller's estimate and updated in place by [`finish`] with the provider's
//! reported tokens and cost. A failed or refused call keeps its row: a failure that spent tokens is
//! still spend.
//!
//! # What a row is not
//!
//! No prompt text, model output, tool result, or secret is stored here. Only identifiers, counts,
//! and a price. An ordinary tool call is audit, not spend; `kind = tool` exists only for a tool that
//! itself spends a model call.
//!
//! # Unpriced is not free
//!
//! [`record`] does not invent a price. The caller passes the value from
//! [`crate::prices::cost_micros`], which is the same function the router uses. A model with no price
//! leaves `cost_micros` at zero and sets `estimated`, and the aggregates count it in
//! `unpriced_calls` so the UI can say "unpriced", never `$0.00`.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The calls that may appear in `kind`.
pub const KINDS: [&str; 5] = ["chat", "tool", "subtask", "routine", "embedding"];

/// The states a row may carry.
pub const STATUSES: [&str; 4] = ["running", "done", "failed", "refused"];

/// The status of a call that has not reported its usage yet.
pub const RUNNING: &str = "running";

/// One model call as the ledger stores it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageEvent {
    /// The identifier.
    pub id: String,
    /// The run this call belongs to, when it belongs to one.
    pub run_id: Option<String>,
    /// A board task, a routine, or `None`.
    pub task_id: Option<String>,
    /// The conversation the call answered in.
    pub conversation_id: Option<String>,
    /// The bot that made the call.
    pub bot_id: Option<String>,
    /// The person whose tokens the call spent.
    pub user_id: Option<String>,
    /// The project the call is attributed to.
    pub project_id: Option<String>,
    /// The provider row, when there is one.
    pub provider_id: Option<String>,
    /// The provider's name, as a person reads it.
    pub provider: String,
    /// The model that answered.
    pub model: String,
    /// One of [`KINDS`].
    pub kind: String,
    /// Input tokens the provider reported, or the caller's estimate.
    pub input_tokens: i64,
    /// Output tokens the provider reported, or the caller's estimate.
    pub output_tokens: i64,
    /// What the call cost in millionths of a dollar, zero when it is unpriced.
    pub cost_micros: i64,
    /// True when the numbers are an estimate or the model has no price.
    pub estimated: bool,
    /// When the call started.
    pub started_at: i64,
    /// When the call finished, or `None` while it is running.
    pub finished_at: Option<i64>,
    /// One of [`STATUSES`].
    pub status: String,
}

/// What a caller knows when it writes a row.
#[derive(Clone, Debug)]
pub struct New<'a> {
    /// The run the call belongs to, when it belongs to one.
    pub run_id: Option<&'a str>,
    /// A board task, a routine, or `None`.
    pub task_id: Option<&'a str>,
    /// The conversation the call answered in.
    pub conversation_id: Option<&'a str>,
    /// The bot that made the call.
    pub bot_id: Option<&'a str>,
    /// The person whose tokens the call spent.
    pub user_id: Option<&'a str>,
    /// The project the call is attributed to.
    pub project_id: Option<&'a str>,
    /// The provider row, when there is one.
    pub provider_id: Option<&'a str>,
    /// The provider's name.
    pub provider: &'a str,
    /// The model that answered.
    pub model: &'a str,
    /// One of [`KINDS`].
    pub kind: &'a str,
    /// Input tokens, reported or estimated.
    pub input_tokens: i64,
    /// Output tokens, reported or estimated.
    pub output_tokens: i64,
    /// Millionths of a dollar, or zero when unpriced.
    pub cost_micros: i64,
    /// True for a pre-call estimate and for an unpriced model.
    pub estimated: bool,
    /// When the call started.
    pub started_at: i64,
    /// When it finished, for a completed row. Ignored while the status is `running`.
    pub finished_at: Option<i64>,
    /// One of [`STATUSES`].
    pub status: &'a str,
}

/// The provider's reported numbers that replace a running estimate.
#[derive(Clone, Debug)]
pub struct Finish<'a> {
    /// Input tokens the provider reported.
    pub input_tokens: i64,
    /// Output tokens the provider reported.
    pub output_tokens: i64,
    /// What the call cost, in millionths of a dollar.
    pub cost_micros: i64,
    /// True when the numbers are still an estimate or the model is unpriced.
    pub estimated: bool,
    /// The final state: `done`, `failed`, or `refused`.
    pub status: &'a str,
    /// When it finished, or `None` for now.
    pub finished_at: Option<i64>,
}

/// The totals over one range, or over one bucket.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Totals {
    /// The calls made.
    pub calls: i64,
    /// Input tokens across those calls.
    pub input_tokens: i64,
    /// Output tokens across those calls.
    pub output_tokens: i64,
    /// Millionths of a dollar across those calls.
    pub cost_micros: i64,
    /// Calls an unpriced model answered, whose cost is zero because it is not known.
    pub unpriced_calls: i64,
}

impl Totals {
    /// Returns input and output tokens together, saturating rather than wrapping.
    #[must_use]
    pub fn tokens(&self) -> i64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    fn add(&mut self, event: &UsageEvent) {
        self.calls = self.calls.saturating_add(1);
        self.input_tokens = self.input_tokens.saturating_add(event.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(event.output_tokens);
        self.cost_micros = self.cost_micros.saturating_add(event.cost_micros);
        if event.estimated && event.cost_micros == 0 {
            self.unpriced_calls = self.unpriced_calls.saturating_add(1);
        }
    }
}

/// One hour's totals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HourBucket {
    /// The first second of the hour.
    pub hour: i64,
    /// The calls and their tokens and cost in that hour.
    pub totals: Totals,
}

/// One group's totals: a bot, model, provider, user, or project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GroupBucket {
    /// The entity's identifier, or an empty string when the call named none.
    pub key: String,
    /// The calls and their tokens and cost for that entity.
    pub totals: Totals,
}

/// One run's totals, as the dashboard's Runs table reads them.
///
/// A run is the calls that share a `run_id`. A call with no `run_id` is a run of one: it is grouped
/// under its own row and marked [`RunBucket::synthetic`], so the table can label it "single call"
/// rather than inventing a run identifier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunBucket {
    /// The run identifier, or the call's own identifier for a call that named no run.
    pub run_id: String,
    /// True when the run identifier is synthetic because the row had none.
    pub synthetic: bool,
    /// The bot that made the calls, or an empty string when they named none.
    pub bot_id: String,
    /// The model the calls used, or an empty string when they named none.
    pub model: String,
    /// The provider the calls went to.
    pub provider: String,
    /// The calls in the run.
    pub calls: i64,
    /// Input tokens across the run.
    pub input_tokens: i64,
    /// Output tokens across the run.
    pub output_tokens: i64,
    /// Millionths of a dollar across the run.
    pub cost_micros: i64,
    /// Calls an unpriced model answered, whose cost is zero because it is not known.
    pub unpriced_calls: i64,
    /// When the first call started.
    pub started_at: i64,
    /// When the last call finished, or `None` while any call is running.
    pub finished_at: Option<i64>,
    /// `running`, `failed`, `refused`, or `done`, in that order of precedence.
    pub status: String,
    /// True when any call in the run has no price.
    pub unpriced: bool,
}

/// Validates the numbers a caller supplies.
///
/// A negative count is not a count, and two counts that cannot be added are a value the aggregates
/// could not represent either. Refusing both here keeps a bad row out of the ledger rather than
/// letting it poison a sum.
fn validate(input_tokens: i64, output_tokens: i64, cost_micros: i64) -> Result<()> {
    if input_tokens < 0 || output_tokens < 0 {
        return Err(AerieError::Invalid(
            "usage tokens are not negative".to_owned(),
        ));
    }
    if cost_micros < 0 {
        return Err(AerieError::Invalid(
            "a usage cost is not negative".to_owned(),
        ));
    }
    if input_tokens.checked_add(output_tokens).is_none() {
        return Err(AerieError::Invalid(
            "the input and output tokens together overflow a signed 64-bit count".to_owned(),
        ));
    }
    Ok(())
}

/// Validates a closed set value.
fn one_of(value: &str, allowed: &[&str], label: &str) -> Result<String> {
    let value = value.trim();
    if !allowed.contains(&value) {
        return Err(AerieError::Invalid(format!(
            "{value:?} is not a usage {label}; use {}",
            allowed.join(", ")
        )));
    }
    Ok(value.to_owned())
}

/// Stores an empty identifier as absent, so a join and a group see the same missing value.
fn optional_id(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Writes one model call.
///
/// A running call carries the caller's estimate; [`finish`] replaces it with the provider's
/// reported numbers. A completed call is written once with its final numbers. The status may be
/// `failed` or `refused`, and the row is kept either way.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown kind or status, a negative token or cost, tokens
/// that overflow together, or a finish before the start, and [`AerieError::Storage`] when the row
/// cannot be written.
pub async fn record(pool: &AnyPool, new: &New<'_>) -> Result<UsageEvent> {
    let kind = one_of(new.kind, &KINDS, "kind")?;
    let status = one_of(new.status, &STATUSES, "status")?;
    validate(new.input_tokens, new.output_tokens, new.cost_micros)?;
    if new.started_at < 0 {
        return Err(AerieError::Invalid(
            "a usage start is not before the epoch".to_owned(),
        ));
    }
    let finished_at = if status == RUNNING {
        None
    } else {
        let finished_at = new.finished_at.unwrap_or_else(now_unix);
        if finished_at < new.started_at {
            return Err(AerieError::Invalid(
                "a usage finish is not before its start".to_owned(),
            ));
        }
        Some(finished_at)
    };
    let id = uuid::Uuid::new_v4().to_string();
    let run_id = optional_id(new.run_id);
    let task_id = optional_id(new.task_id);
    let conversation_id = optional_id(new.conversation_id);
    let bot_id = optional_id(new.bot_id);
    let user_id = optional_id(new.user_id);
    let project_id = optional_id(new.project_id);
    let provider_id = optional_id(new.provider_id);
    let provider = new.provider.trim();
    let model = new.model.trim();
    sqlx::query(
        "INSERT INTO usage_events \
         (id, run_id, task_id, conversation_id, bot_id, user_id, project_id, provider_id, \
          provider, model, kind, input_tokens, output_tokens, cost_micros, estimated, \
          started_at, finished_at, status) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)",
    )
    .bind(&id)
    .bind(run_id.as_deref())
    .bind(task_id.as_deref())
    .bind(conversation_id.as_deref())
    .bind(bot_id.as_deref())
    .bind(user_id.as_deref())
    .bind(project_id.as_deref())
    .bind(provider_id.as_deref())
    .bind(provider)
    .bind(model)
    .bind(&kind)
    .bind(new.input_tokens)
    .bind(new.output_tokens)
    .bind(new.cost_micros)
    .bind(i64::from(new.estimated))
    .bind(new.started_at)
    .bind(finished_at)
    .bind(&status)
    .execute(pool)
    .await?;
    get(pool, &id).await
}

/// Replaces a running row's estimate with the provider's reported usage.
///
/// The row is updated in place, so a task has one row from start to finish and no counter has to be
/// corrected afterwards. A status of `running` leaves `finished_at` empty; a final status sets it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown status, a negative token or cost, tokens that
/// overflow together, or a finish before the row's start; [`AerieError::NotFound`] when the row is
/// not there; and [`AerieError::Storage`] when it cannot be written.
pub async fn finish(pool: &AnyPool, id: &str, finish: &Finish<'_>) -> Result<UsageEvent> {
    let status = one_of(finish.status, &STATUSES, "status")?;
    validate(
        finish.input_tokens,
        finish.output_tokens,
        finish.cost_micros,
    )?;
    let current = get(pool, id).await?;
    let finished_at = if status == RUNNING {
        None
    } else {
        let finished_at = finish.finished_at.unwrap_or_else(now_unix);
        if finished_at < current.started_at {
            return Err(AerieError::Invalid(
                "a usage finish is not before its start".to_owned(),
            ));
        }
        Some(finished_at)
    };
    sqlx::query(
        "UPDATE usage_events SET input_tokens = $2, output_tokens = $3, cost_micros = $4, \
         estimated = $5, status = $6, finished_at = $7 WHERE id = $1",
    )
    .bind(id)
    .bind(finish.input_tokens)
    .bind(finish.output_tokens)
    .bind(finish.cost_micros)
    .bind(i64::from(finish.estimated))
    .bind(&status)
    .bind(finished_at)
    .execute(pool)
    .await?;
    get(pool, id).await
}

/// Returns one row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when it is not there, and [`AerieError::Storage`] when it cannot
/// be read.
pub async fn get(pool: &AnyPool, id: &str) -> Result<UsageEvent> {
    let row = sqlx::query("SELECT * FROM usage_events WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the usage event {id}")))?;
    row_to_event(&row)
}

fn row_to_event(row: &sqlx::any::AnyRow) -> Result<UsageEvent> {
    let estimated: i64 = row.try_get("estimated")?;
    Ok(UsageEvent {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        task_id: row.try_get("task_id")?,
        conversation_id: row.try_get("conversation_id")?,
        bot_id: row.try_get("bot_id")?,
        user_id: row.try_get("user_id")?,
        project_id: row.try_get("project_id")?,
        provider_id: row.try_get("provider_id")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        kind: row.try_get("kind")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cost_micros: row.try_get("cost_micros")?,
        estimated: estimated != 0,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        status: row.try_get("status")?,
    })
}

fn totals_of_row(row: &sqlx::any::AnyRow) -> Result<Totals> {
    Ok(Totals {
        calls: row.try_get("calls")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cost_micros: row.try_get("cost_micros")?,
        unpriced_calls: row.try_get("unpriced_calls")?,
    })
}

/// Returns the totals for calls that started in `[from, to)`.
///
/// A running row is included: it is a call that exists and has an estimate, and the caller can see
/// the running rows separately through [`active`]. `unpriced_calls` counts rows whose cost is zero
/// because no price is known, so an unpriced model is never reported as free.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn totals(pool: &AnyPool, from: i64, to: i64) -> Result<Totals> {
    let row = sqlx::query(
        "SELECT COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2",
    )
    .bind(from)
    .bind(to)
    .fetch_one(pool)
    .await?;
    totals_of_row(&row)
}

/// Returns one bucket per hour that had a call, oldest first.
///
/// The bucket is `started_at / 3600 * 3600`, which is integer division on both servers: the hourly
/// tally is a `GROUP BY`, not a second table that can drift.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_hour(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<HourBucket>> {
    let rows = sqlx::query(
        "SELECT (started_at / 3600) * 3600 AS hour, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY hour ORDER BY hour",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(HourBucket {
                hour: row.try_get("hour")?,
                totals: totals_of_row(row)?,
            })
        })
        .collect()
}

/// Shared shape for the entity groupings, so the aggregate columns stay one definition.
async fn grouped(
    pool: &AnyPool,
    from: i64,
    to: i64,
    sql: &'static str,
) -> Result<Vec<GroupBucket>> {
    let rows = sqlx::query(sql).bind(from).bind(to).fetch_all(pool).await?;
    rows.iter()
        .map(|row| {
            Ok(GroupBucket {
                key: row.try_get("key")?,
                totals: totals_of_row(row)?,
            })
        })
        .collect()
}

/// Returns the totals per bot for calls that started in `[from, to)`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_agent(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<GroupBucket>> {
    grouped(
        pool,
        from,
        to,
        "SELECT COALESCE(bot_id, '') AS key, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY COALESCE(bot_id, '') ORDER BY key",
    )
    .await
}

/// Returns the totals per model for calls that started in `[from, to)`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_model(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<GroupBucket>> {
    grouped(
        pool,
        from,
        to,
        "SELECT model AS key, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY model ORDER BY key",
    )
    .await
}

/// Returns the totals per provider name for calls that started in `[from, to)`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_provider(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<GroupBucket>> {
    grouped(
        pool,
        from,
        to,
        "SELECT provider AS key, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY provider ORDER BY key",
    )
    .await
}

/// Returns the totals per person for calls that started in `[from, to)`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_user(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<GroupBucket>> {
    grouped(
        pool,
        from,
        to,
        "SELECT COALESCE(user_id, '') AS key, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY COALESCE(user_id, '') ORDER BY key",
    )
    .await
}

/// Returns the totals per project for calls that started in `[from, to)`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_project(pool: &AnyPool, from: i64, to: i64) -> Result<Vec<GroupBucket>> {
    grouped(
        pool,
        from,
        to,
        "SELECT COALESCE(project_id, '') AS key, COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY COALESCE(project_id, '') ORDER BY key",
    )
    .await
}

/// Returns the calls still running, oldest first.
///
/// This is the dashboard's running tasks and the hub's in-flight badges. A running row carries the
/// caller's estimate until [`finish`] replaces it with the provider's reported numbers.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn active(pool: &AnyPool) -> Result<Vec<UsageEvent>> {
    events(
        pool,
        "SELECT * FROM usage_events WHERE status = 'running' \
                  ORDER BY started_at ASC, id ASC",
    )
    .await
}

/// Returns recent runs, newest first, one row per `run_id`.
///
/// A call that named no run is its own run of one: grouping by `COALESCE(run_id, id)` keeps such a
/// call separate instead of folding every unattributed call into one invented run. The caller can
/// tell the two apart with [`RunBucket::synthetic`].
///
/// The status of a run is the most serious state any of its calls reached: a run with one failed
/// call is failed even when its other calls finished. A run with a call still running is running.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_run(pool: &AnyPool, from: i64, to: i64, limit: i64) -> Result<Vec<RunBucket>> {
    let rows = sqlx::query(
        "SELECT COALESCE(run_id, id) AS run_key, \
         (CASE WHEN run_id IS NULL THEN 1 ELSE 0 END) AS synthetic, \
         COALESCE(MIN(bot_id), '') AS bot_id, \
         COALESCE(MIN(model), '') AS model, \
         COALESCE(MIN(provider), '') AS provider, \
         COUNT(*) AS calls, \
         CAST(COALESCE(SUM(input_tokens), 0) AS BIGINT) AS input_tokens, \
         CAST(COALESCE(SUM(output_tokens), 0) AS BIGINT) AS output_tokens, \
         CAST(COALESCE(SUM(cost_micros), 0) AS BIGINT) AS cost_micros, \
         CAST(COALESCE(SUM(CASE WHEN estimated = 1 AND cost_micros = 0 THEN 1 ELSE 0 END), 0) \
              AS BIGINT) AS unpriced_calls, \
         MIN(started_at) AS started_at, \
         CASE WHEN SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END) > 0 THEN NULL \
              ELSE MAX(finished_at) END AS finished_at, \
         CASE WHEN SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END) > 0 THEN 'running' \
              WHEN SUM(CASE WHEN status = 'failed' THEN 1 ELSE 0 END) > 0 THEN 'failed' \
              WHEN SUM(CASE WHEN status = 'refused' THEN 1 ELSE 0 END) > 0 THEN 'refused' \
              ELSE 'done' END AS status \
         FROM usage_events WHERE started_at >= $1 AND started_at < $2 \
         GROUP BY run_id, COALESCE(run_id, id) \
         ORDER BY started_at DESC, run_key DESC LIMIT $3",
    )
    .bind(from)
    .bind(to)
    .bind(limit.clamp(1, 500))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let synthetic: i64 = row.try_get("synthetic")?;
            let unpriced_calls: i64 = row.try_get("unpriced_calls")?;
            Ok(RunBucket {
                run_id: row.try_get("run_key")?,
                synthetic: synthetic != 0,
                bot_id: row.try_get("bot_id")?,
                model: row.try_get("model")?,
                provider: row.try_get("provider")?,
                calls: row.try_get("calls")?,
                input_tokens: row.try_get("input_tokens")?,
                output_tokens: row.try_get("output_tokens")?,
                cost_micros: row.try_get("cost_micros")?,
                unpriced_calls,
                started_at: row.try_get("started_at")?,
                finished_at: row.try_get("finished_at")?,
                status: row.try_get("status")?,
                unpriced: unpriced_calls > 0,
            })
        })
        .collect()
}

/// Returns every call of one run, oldest first.
///
/// This is the selected node's context and cost. The caller sums the rows with [`totals_of`] when it
/// wants one badge; a finished row already holds the provider's report, and a running row is marked
/// as an estimate.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn for_run(pool: &AnyPool, run_id: &str) -> Result<Vec<UsageEvent>> {
    let rows =
        sqlx::query("SELECT * FROM usage_events WHERE run_id = $1 ORDER BY started_at ASC, id ASC")
            .bind(run_id)
            .fetch_all(pool)
            .await?;
    rows.iter().map(row_to_event).collect()
}

/// Runs one event query and reads every row.
async fn events(pool: &AnyPool, sql: &'static str) -> Result<Vec<UsageEvent>> {
    let rows = sqlx::query(sql).fetch_all(pool).await?;
    rows.iter().map(row_to_event).collect()
}

/// Sums events the caller already has, such as one run's rows.
///
/// This is the same arithmetic the SQL aggregates use, so a badge built from [`for_run`] and the
/// hourly strip built from [`by_hour`] cannot disagree. Running rows are included, and an estimated
/// zero is counted as unpriced.
#[must_use]
pub fn totals_of(events: &[UsageEvent]) -> Totals {
    let mut totals = Totals::default();
    for event in events {
        totals.add(event);
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    fn new<'a>(run: &'a str, bot: &'a str, model: &'a str) -> New<'a> {
        New {
            run_id: Some(run),
            task_id: Some("task"),
            conversation_id: Some("conversation"),
            bot_id: Some(bot),
            user_id: Some("owner"),
            project_id: Some("acme"),
            provider_id: Some("provider"),
            provider: "main",
            model,
            kind: "chat",
            input_tokens: 100,
            output_tokens: 20,
            cost_micros: 0,
            estimated: false,
            started_at: 0,
            finished_at: Some(0),
            status: "done",
        }
    }

    #[tokio::test]
    async fn an_hourly_bucket_groups_by_the_hour_the_call_started() {
        let store = store().await;
        // Two calls in the first hour, one in the second, one in the third.
        for (started_at, input) in [(10, 100), (3_700, 200), (3_800, 300), (7_200, 400)] {
            let mut event = new("run", "builder", "qwen");
            event.started_at = started_at;
            event.finished_at = Some(started_at + 1);
            event.input_tokens = input;
            event.output_tokens = 10;
            event.cost_micros = 5;
            record(store.pool(), &event).await.unwrap();
        }
        let buckets = by_hour(store.pool(), 0, 10_000).await.unwrap();
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].hour, 0);
        assert_eq!(buckets[0].totals.calls, 1);
        assert_eq!(buckets[0].totals.input_tokens, 100);
        assert_eq!(buckets[1].hour, 3_600);
        assert_eq!(buckets[1].totals.calls, 2);
        assert_eq!(buckets[1].totals.input_tokens, 500);
        assert_eq!(buckets[2].hour, 7_200);
        assert_eq!(buckets[2].totals.calls, 1);
        // The range is half-open: the call at 10 is in [10, 11), not [0, 10).
        assert_eq!(
            by_hour(store.pool(), 10, 11).await.unwrap()[0].totals.calls,
            1
        );
        assert!(by_hour(store.pool(), 0, 10).await.unwrap().is_empty());
        assert!(by_hour(store.pool(), 11, 3_700).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn each_agent_and_model_gets_its_own_totals() {
        let store = store().await;
        let mut first = new("run", "builder", "qwen");
        first.input_tokens = 100;
        first.cost_micros = 10;
        record(store.pool(), &first).await.unwrap();
        let mut second = new("run", "reviewer", "qwen");
        second.input_tokens = 200;
        second.cost_micros = 20;
        record(store.pool(), &second).await.unwrap();
        let mut third = new("run", "builder", "other");
        third.input_tokens = 300;
        third.cost_micros = 30;
        record(store.pool(), &third).await.unwrap();

        let agents = by_agent(store.pool(), 0, 10).await.unwrap();
        assert_eq!(agents.len(), 2);
        let builder = agents.iter().find(|group| group.key == "builder").unwrap();
        assert_eq!(builder.totals.calls, 2);
        assert_eq!(builder.totals.input_tokens, 400);
        assert_eq!(builder.totals.cost_micros, 40);
        let reviewer = agents.iter().find(|group| group.key == "reviewer").unwrap();
        assert_eq!(reviewer.totals.calls, 1);
        assert_eq!(reviewer.totals.input_tokens, 200);

        let models = by_model(store.pool(), 0, 10).await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(
            models
                .iter()
                .find(|group| group.key == "qwen")
                .unwrap()
                .totals
                .calls,
            2
        );
        // The other groupings answer too, from the same rows.
        assert_eq!(
            by_provider(store.pool(), 0, 10).await.unwrap()[0].key,
            "main"
        );
        assert_eq!(by_user(store.pool(), 0, 10).await.unwrap()[0].key, "owner");
        assert_eq!(
            by_project(store.pool(), 0, 10).await.unwrap()[0].key,
            "acme"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_unpriced_call_costs_zero_and_is_counted_apart_from_a_priced_one() {
        let store = store().await;
        let mut unpriced = new("run", "builder", "unknown");
        unpriced.cost_micros = 0;
        unpriced.estimated = true;
        record(store.pool(), &unpriced).await.unwrap();
        let mut priced = new("run", "builder", "qwen");
        priced.cost_micros = 123;
        record(store.pool(), &priced).await.unwrap();
        // A free model costs zero as a fact, not because its price is unknown.
        let mut free = new("run", "builder", "local");
        free.cost_micros = 0;
        free.estimated = false;
        record(store.pool(), &free).await.unwrap();

        let totals = totals(store.pool(), 0, 10).await.unwrap();
        assert_eq!(totals.calls, 3);
        assert_eq!(totals.cost_micros, 123, "a cost is never invented");
        assert_eq!(totals.unpriced_calls, 1);
        let models = by_model(store.pool(), 0, 10).await.unwrap();
        let unknown = models.iter().find(|group| group.key == "unknown").unwrap();
        assert_eq!(unknown.totals.cost_micros, 0);
        assert_eq!(unknown.totals.unpriced_calls, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_failed_call_keeps_its_row_and_its_spend() {
        let store = store().await;
        let mut failed = new("run", "builder", "qwen");
        failed.status = "failed";
        failed.input_tokens = 500;
        failed.cost_micros = 7;
        record(store.pool(), &failed).await.unwrap();
        let totals = totals(store.pool(), 0, 10).await.unwrap();
        assert_eq!(totals.calls, 1, "a failed call is still a call");
        assert_eq!(totals.input_tokens, 500);
        assert_eq!(totals.cost_micros, 7);
        store.close().await;
    }

    #[tokio::test]
    async fn finishing_a_running_row_replaces_the_estimate_with_the_report() {
        let store = store().await;
        let mut estimate = new("run", "builder", "qwen");
        estimate.status = "running";
        estimate.input_tokens = 1_000;
        estimate.output_tokens = 0;
        estimate.cost_micros = 0;
        estimate.estimated = true;
        estimate.finished_at = None;
        let running = record(store.pool(), &estimate).await.unwrap();
        assert_eq!(running.status, "running");
        assert_eq!(running.finished_at, None);
        assert_eq!(active(store.pool()).await.unwrap().len(), 1);
        assert_eq!(for_run(store.pool(), "run").await.unwrap().len(), 1);

        let done = finish(
            store.pool(),
            &running.id,
            &Finish {
                input_tokens: 1_200,
                output_tokens: 300,
                cost_micros: 900,
                estimated: false,
                status: "done",
                finished_at: Some(5),
            },
        )
        .await
        .unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.input_tokens, 1_200);
        assert_eq!(done.output_tokens, 300);
        assert_eq!(done.cost_micros, 900);
        assert!(!done.estimated);
        assert_eq!(done.finished_at, Some(5));
        assert!(active(store.pool()).await.unwrap().is_empty());
        // One row from start to finish: the estimate was replaced, not added to.
        let totals = totals(store.pool(), 0, 10).await.unwrap();
        assert_eq!(totals.calls, 1);
        assert_eq!(totals.input_tokens, 1_200);
        assert_eq!(totals.cost_micros, 900);
        let run = for_run(store.pool(), "run").await.unwrap();
        assert_eq!(totals_of(&run), totals);
        assert_eq!(run[0].started_at, 0);
        store.close().await;
    }

    #[tokio::test]
    async fn a_negative_overflowing_or_unknown_row_is_refused() {
        let store = store().await;
        let mut negative = new("run", "builder", "qwen");
        negative.input_tokens = -1;
        assert!(record(store.pool(), &negative).await.is_err());
        let mut negative_cost = new("run", "builder", "qwen");
        negative_cost.cost_micros = -1;
        assert!(record(store.pool(), &negative_cost).await.is_err());
        let mut overflow = new("run", "builder", "qwen");
        overflow.input_tokens = i64::MAX;
        overflow.output_tokens = 1;
        assert!(record(store.pool(), &overflow).await.is_err());
        let mut before_epoch = new("run", "builder", "qwen");
        before_epoch.started_at = -1;
        assert!(record(store.pool(), &before_epoch).await.is_err());
        let mut backwards = new("run", "builder", "qwen");
        backwards.started_at = 10;
        backwards.finished_at = Some(9);
        assert!(record(store.pool(), &backwards).await.is_err());
        let mut unknown_kind = new("run", "builder", "qwen");
        unknown_kind.kind = "not_a_call";
        assert!(record(store.pool(), &unknown_kind).await.is_err());
        let mut unknown_status = new("run", "builder", "qwen");
        unknown_status.status = "pending";
        assert!(record(store.pool(), &unknown_status).await.is_err());
        // A refused write leaves no row behind.
        assert_eq!(
            totals(store.pool(), 0, 10).await.unwrap(),
            Totals::default()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn one_run_sums_to_the_same_totals_the_ledger_reports() {
        let store = store().await;
        let mut first = new("run", "builder", "qwen");
        first.input_tokens = 100;
        first.output_tokens = 10;
        first.cost_micros = 40;
        record(store.pool(), &first).await.unwrap();
        let mut second = new("run", "builder", "qwen");
        second.input_tokens = 200;
        second.output_tokens = 20;
        second.cost_micros = 60;
        record(store.pool(), &second).await.unwrap();
        let mut other = new("elsewhere", "builder", "qwen");
        other.input_tokens = 900;
        record(store.pool(), &other).await.unwrap();

        let run = for_run(store.pool(), "run").await.unwrap();
        assert_eq!(run.len(), 2);
        let run_totals = totals_of(&run);
        assert_eq!(run_totals.calls, 2);
        assert_eq!(run_totals.input_tokens, 300);
        assert_eq!(run_totals.output_tokens, 30);
        assert_eq!(run_totals.cost_micros, 100);
        assert_eq!(run_totals.tokens(), 330);
        assert_eq!(totals(store.pool(), 0, 10).await.unwrap().calls, 3);
        store.close().await;
    }

    #[tokio::test]
    async fn recent_runs_group_by_run_and_label_a_call_with_no_run() {
        let store = store().await;
        let mut first = new("run-a", "builder", "qwen");
        first.started_at = 10;
        first.finished_at = Some(12);
        first.input_tokens = 100;
        first.output_tokens = 10;
        first.cost_micros = 40;
        record(store.pool(), &first).await.unwrap();
        let mut second = new("run-a", "builder", "qwen");
        second.started_at = 11;
        second.finished_at = Some(13);
        second.input_tokens = 200;
        second.output_tokens = 20;
        second.cost_micros = 60;
        record(store.pool(), &second).await.unwrap();
        // A call that named no run is its own run, not part of a made-up one.
        let mut single = new("unused", "reviewer", "unknown");
        single.run_id = None;
        single.started_at = 14;
        single.finished_at = Some(15);
        single.input_tokens = 30;
        single.output_tokens = 3;
        single.cost_micros = 0;
        single.estimated = true;
        let single = record(store.pool(), &single).await.unwrap();

        let runs = by_run(store.pool(), 0, 100, 10).await.unwrap();
        assert_eq!(runs.len(), 2);
        let run = runs.iter().find(|run| run.run_id == "run-a").unwrap();
        assert!(!run.synthetic);
        assert_eq!(run.calls, 2);
        assert_eq!(run.input_tokens, 300);
        assert_eq!(run.output_tokens, 30);
        assert_eq!(run.cost_micros, 100);
        assert_eq!(run.started_at, 10);
        assert_eq!(run.finished_at, Some(13));
        assert_eq!(run.status, "done");
        let lone = runs.iter().find(|run| run.run_id == single.id).unwrap();
        assert!(lone.synthetic);
        assert_eq!(lone.calls, 1);
        assert_eq!(lone.bot_id, "reviewer");
        assert!(lone.unpriced);
        assert_eq!(lone.unpriced_calls, 1);
        // Newest first.
        assert_eq!(runs[0].run_id, single.id);
        store.close().await;
    }

    #[tokio::test]
    async fn a_running_run_says_running_and_a_failed_one_outranks_a_done_one() {
        let store = store().await;
        let mut done = new("run-b", "builder", "qwen");
        done.started_at = 20;
        done.finished_at = Some(21);
        record(store.pool(), &done).await.unwrap();
        let mut failed = new("run-b", "builder", "qwen");
        failed.status = "failed";
        failed.started_at = 21;
        failed.finished_at = Some(22);
        record(store.pool(), &failed).await.unwrap();

        let mut estimate = new("run-c", "builder", "qwen");
        estimate.status = "running";
        estimate.started_at = 30;
        estimate.finished_at = None;
        estimate.input_tokens = 1_000;
        estimate.estimated = true;
        let running = record(store.pool(), &estimate).await.unwrap();
        assert_eq!(active(store.pool()).await.unwrap().len(), 1);

        let runs = by_run(store.pool(), 0, 100, 10).await.unwrap();
        let failed_run = runs.iter().find(|run| run.run_id == "run-b").unwrap();
        assert_eq!(failed_run.status, "failed");
        let running_run = runs.iter().find(|run| run.run_id == "run-c").unwrap();
        assert_eq!(running_run.status, "running");
        assert_eq!(running_run.finished_at, None);
        assert_eq!(running_run.input_tokens, 1_000);

        // Finishing the same row keeps one run row and no duplicate.
        finish(
            store.pool(),
            &running.id,
            &Finish {
                input_tokens: 1_200,
                output_tokens: 100,
                cost_micros: 5,
                estimated: false,
                status: "done",
                finished_at: Some(31),
            },
        )
        .await
        .unwrap();
        let runs = by_run(store.pool(), 0, 100, 10).await.unwrap();
        let run = runs.iter().find(|run| run.run_id == "run-c").unwrap();
        assert_eq!(run.calls, 1);
        assert_eq!(run.status, "done");
        assert_eq!(run.finished_at, Some(31));
        assert!(active(store.pool()).await.unwrap().is_empty());
        store.close().await;
    }

    /// The aggregates on a real server.
    ///
    /// `SUM` is `numeric` there and an integer here, and a group by an integer division is the
    /// hourly bucket the dashboard reads. The timestamps are far in the future so the totals over
    /// this narrow range cannot include another test's rows on the shared database.
    #[tokio::test]
    async fn usage_aggregates_on_postgres_decode_and_group() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let store = crate::Store::open_url(&url, 5).await.unwrap();
        let base = 4_000_000_000_i64;
        let run = format!("run-{}", uuid::Uuid::new_v4());
        let bot = format!("bot-{}", uuid::Uuid::new_v4());
        let model = format!("model-{}", uuid::Uuid::new_v4());
        for (offset, status, input, output, cost) in [
            (10_i64, "done", 100_i64, 10_i64, 40_i64),
            (20, "failed", 200, 20, 60),
        ] {
            let mut event = new(&run, &bot, &model);
            event.started_at = base + offset;
            event.finished_at = Some(base + offset + 1);
            event.status = status;
            event.input_tokens = input;
            event.output_tokens = output;
            event.cost_micros = cost;
            record(store.pool(), &event).await.unwrap();
        }
        let mut estimate = new(&run, &bot, &model);
        estimate.started_at = base + 30;
        estimate.finished_at = None;
        estimate.status = "running";
        estimate.input_tokens = 1_000;
        estimate.output_tokens = 0;
        estimate.cost_micros = 0;
        estimate.estimated = true;
        let running = record(store.pool(), &estimate).await.unwrap();
        finish(
            store.pool(),
            &running.id,
            &Finish {
                input_tokens: 120,
                output_tokens: 12,
                cost_micros: 7,
                estimated: false,
                status: "done",
                finished_at: Some(base + 40),
            },
        )
        .await
        .unwrap();

        let totals = totals(store.pool(), base, base + 3_600).await.unwrap();
        assert_eq!(totals.calls, 3);
        assert_eq!(totals.input_tokens, 420);
        assert_eq!(totals.output_tokens, 42);
        assert_eq!(totals.cost_micros, 107);
        assert_eq!(totals.unpriced_calls, 0);
        let hours = by_hour(store.pool(), base, base + 3_600).await.unwrap();
        assert_eq!(hours.len(), 1);
        assert_eq!(hours[0].totals.calls, 3);
        let agents = by_agent(store.pool(), base, base + 3_600).await.unwrap();
        let agent = agents.iter().find(|group| group.key == bot).unwrap();
        assert_eq!(agent.totals.calls, 3);
        assert_eq!(agent.totals.cost_micros, 107);
        let run_rows = for_run(store.pool(), &run).await.unwrap();
        assert_eq!(run_rows.len(), 3);
        assert_eq!(totals_of(&run_rows).cost_micros, 107);
        assert!(
            active(store.pool())
                .await
                .unwrap()
                .iter()
                .all(|event| event.run_id.as_deref() != Some(run.as_str()))
        );
        store.close().await;
    }
}
