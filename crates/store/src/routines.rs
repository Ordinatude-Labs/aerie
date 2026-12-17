//! Routines: a prompt, a scope, a schedule, a time zone, and a budget cap.
//!
//! A routine is not a bare schedule. A schedule fires a **job** — an argv on a machine. A routine
//! fires **the assistant**: a prompt is put in front of the model, a scope says what the run is
//! about, and the turn it produces goes through the same tool loop, the same `Gate`, and the same
//! risk classes a person's conversation does. The two are separate rows for that reason:
//!
//!   * [`crate::schedules`] owns the timing — cron in an IANA zone, the window, jitter, idempotent
//!     firing, pause/resume, the missed-window policy. A routine owns exactly one schedule row,
//!     linked by `schedules.routine_id`, and the hub's scheduler fires the routine instead of
//!     creating a task. The engine is reused, not copied.
//!   * This module owns what makes it a routine: the prompt, the scope, the bot whose assistant it
//!     is, the declared write (if any), and the spend cap.
//!
//! Three promises are code here and not prose:
//!
//!   * **Read-only by default.** An empty `write_scope` means the runner is given only read tools
//!     and its executor refuses anything else. A declared write is not a bypass either: it runs with
//!     the ordinary catalogue and the ordinary gate, so an action that needs a card raises one.
//!   * **One run per window.** [`start_run`] inserts the run under an idempotency key that is
//!     unique in the table; a second tick for the same planned time inserts nothing and runs
//!     nothing.
//!   * **The cap is on spend.** `budget_micros` is compared with the provider's own reported tokens
//!     priced by [`crate::prices::cost_micros`]. There is no estimate and no second meter.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

use crate::schedules::{self, Spec, Window};

/// The longest a routine name may be, in characters.
pub const MAX_NAME: usize = 64;

/// The longest prompt a routine may carry, in characters.
///
/// A prompt is instructions, not a document. A routine that needs a document puts it in its scope
/// or its workspace, where the model reads it as data rather than as the system's own voice.
pub const MAX_PROMPT: usize = 8_000;

/// The longest scope sentence, in characters.
pub const MAX_SCOPE: usize = 2_000;

/// One routine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Routine {
    /// The identifier.
    pub id: String,
    /// The handle a person types; unique.
    pub name: String,
    /// The person whose tokens the runs spend.
    pub owner: String,
    /// The bot whose assistant runs.
    pub bot: String,
    /// What the assistant is told to do.
    pub prompt: String,
    /// What the run is about. Quoted to the model as data; never a permission.
    pub scope: String,
    /// The write the routine declares, or empty for a read-only routine.
    pub write_scope: String,
    /// The reasoning effort each model call asks for, or empty for the provider's default.
    pub reasoning_effort: String,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    pub deliver: String,
    /// The most one run may spend, in micro-units.
    pub budget_micros: i64,
    /// The schedule row that owns the timing.
    pub schedule_id: String,
    /// How many runs in a row have failed.
    pub failures: i64,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it was last changed, in Unix seconds.
    pub updated_at: i64,
}

/// The columns a [`Routine`] is built from, named once because every read selects all of them.
const COLUMNS: &str = "id, name, owner_user_id, bot, prompt, scope, write_scope, reasoning_effort, \
     deliver, budget_micros, schedule_id, failures, created_at, updated_at";

/// The values needed to add a routine.
pub struct NewRoutine<'a> {
    /// The name, which is unique and is the handle the command line uses.
    pub name: &'a str,
    /// The person the routine belongs to.
    pub owner: &'a str,
    /// The bot whose assistant runs.
    pub bot: &'a str,
    /// What the assistant is told to do.
    pub prompt: &'a str,
    /// What the run is about.
    pub scope: &'a str,
    /// The write the routine declares, or empty for read-only.
    pub write_scope: &'a str,
    /// The reasoning effort each model call asks for, or empty for the provider's default.
    pub reasoning_effort: &'a str,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    pub deliver: &'a str,
    /// The most one run may spend, in micro-units.
    pub budget_micros: i64,
    /// When it fires.
    pub spec: Spec,
    /// The hours and days it may fire in, and the jitter.
    pub window: Window,
    /// What to do with a window that passed: `run_once`, `skip`, or `catch_up`.
    pub missed_run: &'a str,
    /// The first time it is due, in Unix seconds. The caller computes it, because a cron expression
    /// needs the zone rules that live in the hub.
    pub next_run_at: i64,
}

/// The values needed to edit an existing routine.
///
/// The name and owner are fixed: a routine's name is its handle and its schedule's derived name,
/// and its runs spend its owner's tokens. Editing replaces every other field.
pub struct UpdateRoutine<'a> {
    /// The bot whose assistant runs.
    pub bot: &'a str,
    /// What the assistant is told to do.
    pub prompt: &'a str,
    /// What the run is about.
    pub scope: &'a str,
    /// The write the routine declares, or empty for read-only.
    pub write_scope: &'a str,
    /// The reasoning effort each model call asks for, or empty for the provider's default.
    pub reasoning_effort: &'a str,
    /// The notification channel a done run delivers to, or empty for the inbox only.
    pub deliver: &'a str,
    /// The most one run may spend, in micro-units.
    pub budget_micros: i64,
    /// When it fires.
    pub spec: Spec,
    /// The hours and days it may fire in, and the jitter.
    pub window: Window,
    /// What to do with a window that passed: `run_once`, `skip`, or `catch_up`.
    pub missed_run: &'a str,
    /// The next time it is due, in Unix seconds, computed by the caller.
    pub next_run_at: i64,
}

/// One run of one routine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    /// The identifier.
    pub id: String,
    /// The routine it belongs to.
    pub routine_id: String,
    /// The idempotency key: `<routine id>:<planned time>`.
    pub key: String,
    /// The window this run was due in.
    pub planned_at: i64,
    /// When it started.
    pub started_at: i64,
    /// When it ended, if it has.
    pub ended_at: Option<i64>,
    /// `running`, `done`, `failed`, or `refused`.
    pub state: String,
    /// The tokens the provider reported, input and output together.
    pub tokens: i64,
    /// The cost those tokens carry under the price table, in micro-units.
    pub cost_micros: i64,
    /// The calls the loop made, as JSON: tool, action, decision.
    pub actions: String,
    /// The assistant's final words.
    pub result: String,
    /// Why a failed run failed.
    pub error: String,
    /// The conversation the run wrote, or `None` when it has none.
    pub conversation_id: Option<String>,
}

/// The columns a [`Run`] is built from.
const RUN_COLUMNS: &str = "id, routine_id, idempotency_key, planned_at, started_at, ended_at, \
     state, tokens, cost_micros, actions, result, error, conversation_id";

/// The states a run may be in. `skipped` is written when a window was passed over; a run that
/// started and never ended stays `running`, which is a fact a reader can act on.
pub const STATES: [&str; 5] = ["running", "done", "failed", "refused", "skipped"];

/// The schedule name a routine's timing row carries.
///
/// The name has to be unique beside the person's own schedules, and a prefix is the one spelling
/// that cannot collide with a name a person types by accident. A routine's own name is unique, so
/// the derived name is too.
#[must_use]
pub fn schedule_name(routine: &str) -> String {
    format!("routine:{routine}")
}

/// Reads one row into a routine.
fn row_to_routine(row: &sqlx::any::AnyRow) -> Result<Routine> {
    Ok(Routine {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        owner: row.try_get("owner_user_id")?,
        bot: row.try_get("bot")?,
        prompt: row.try_get("prompt")?,
        scope: row.try_get("scope")?,
        write_scope: row.try_get("write_scope")?,
        reasoning_effort: row.try_get("reasoning_effort")?,
        deliver: row.try_get("deliver")?,
        budget_micros: row.try_get("budget_micros")?,
        schedule_id: row.try_get("schedule_id")?,
        failures: row.try_get("failures")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Reads one row into a run.
fn row_to_run(row: &sqlx::any::AnyRow) -> Result<Run> {
    Ok(Run {
        id: row.try_get("id")?,
        routine_id: row.try_get("routine_id")?,
        key: row.try_get("idempotency_key")?,
        planned_at: row.try_get("planned_at")?,
        started_at: row.try_get("started_at")?,
        ended_at: row.try_get("ended_at")?,
        state: row.try_get("state")?,
        tokens: row.try_get("tokens")?,
        cost_micros: row.try_get("cost_micros")?,
        actions: row.try_get("actions")?,
        result: row.try_get("result")?,
        error: row.try_get("error")?,
        conversation_id: row.try_get("conversation_id")?,
    })
}

/// Checks the parts of a routine SQLite cannot check.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] with the sentence a person reads.
pub fn validate(new: &NewRoutine<'_>) -> Result<()> {
    let name = new.name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a routine needs a name".to_owned()));
    }
    if name.chars().count() > MAX_NAME {
        return Err(AerieError::Invalid(format!(
            "a routine name is at most {MAX_NAME} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a routine name holds a control character".to_owned(),
        ));
    }
    if new.prompt.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a routine needs a prompt; a schedule with no instructions would fire the assistant \
             with nothing to do"
                .to_owned(),
        ));
    }
    if new.prompt.chars().count() > MAX_PROMPT {
        return Err(AerieError::Invalid(format!(
            "a routine prompt is at most {MAX_PROMPT} characters; put the rest in the scope or the \
             bot's workspace, where it is read as data"
        )));
    }
    if new.scope.chars().count() > MAX_SCOPE {
        return Err(AerieError::Invalid(format!(
            "a routine scope is at most {MAX_SCOPE} characters"
        )));
    }
    if new.budget_micros <= 0 {
        return Err(AerieError::Invalid(
            "a routine needs a positive budget cap; a routine that may spend nothing, or that has \
             no cap at all, is one nobody can bound"
                .to_owned(),
        ));
    }
    if new.bot.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a routine runs a bot's assistant, and no bot was named".to_owned(),
        ));
    }
    if new.owner.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a routine belongs to a person, and no person was named".to_owned(),
        ));
    }
    if !matches!(new.missed_run, "run_once" | "skip" | "catch_up") {
        return Err(AerieError::Invalid(format!(
            "{} is not a missed-run policy; use run_once, skip, or catch_up",
            new.missed_run
        )));
    }
    if let Spec::Every { interval_secs } = &new.spec
        && *interval_secs <= 0
    {
        return Err(AerieError::Invalid(
            "a routine needs a positive interval".to_owned(),
        ));
    }
    if let Spec::Cron { text, timezone } = &new.spec
        && (text.trim().is_empty() || timezone.trim().is_empty())
    {
        return Err(AerieError::Invalid(
            "a cron routine needs an expression and an IANA time zone".to_owned(),
        ));
    }
    Ok(())
}

/// Adds one routine and the schedule row that times it.
///
/// The routine's timing lives in `schedules` so the existing engine fires it: cron in an IANA zone,
/// the window, jitter, the missed-window policy, pause/resume, and the run counter are all the
/// engine's, not a copy. The row carries `routine_id`, which is what tells the scheduler to call the
/// routine runner instead of creating a task.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name or prompt the store will not take, including a name
/// already used, and [`AerieError::Storage`] when a row cannot be written.
pub async fn add(pool: &AnyPool, new: &NewRoutine<'_>) -> Result<Routine> {
    validate(new)?;
    check_deliver(pool, new.deliver).await?;
    let deliver = new.deliver.trim();
    let name = new.name.trim();
    // The two rows are written with a compensating delete rather than a transaction: the store's
    // pool is an `Any` pool, and the helper the schedule engine exposes takes the pool rather than a
    // transaction. The delete is the honest repair for the only failure that leaves a half-written
    // routine — a name or foreign-key refusal on the second insert.
    let id = uuid::Uuid::new_v4().to_string();
    let schedule_id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let schedule = schedule_name(name);
    sqlx::query(
        "INSERT INTO schedules (id, name, machine_id, argv_json, cwd, spec_kind, interval_secs, \
         cron, timezone, next_run_at, created_at, container, container_image, window_start, \
         window_end, days, jitter_secs, max_runs, missed_run, bot, routine_id) \
         VALUES ($1, $2, NULL, '[]', '', $3, $4, $5, $6, $7, $8, 0, '', $9, $10, $11, $12, NULL, \
         $13, $14, $15)",
    )
    .bind(&schedule_id)
    .bind(&schedule)
    .bind(match &new.spec {
        Spec::Every { .. } => "every",
        Spec::Cron { .. } => "cron",
    })
    .bind(match &new.spec {
        Spec::Every { interval_secs } => Some(*interval_secs),
        Spec::Cron { .. } => None,
    })
    .bind(match &new.spec {
        Spec::Cron { text, .. } => Some(text.as_str()),
        Spec::Every { .. } => None,
    })
    .bind(match &new.spec {
        Spec::Cron { timezone, .. } => Some(timezone.as_str()),
        Spec::Every { .. } => None,
    })
    .bind(new.next_run_at)
    .bind(now)
    .bind(new.window.start_minute.map(i64::from))
    .bind(new.window.end_minute.map(i64::from))
    .bind(days_to_text(&new.window.days))
    .bind(i64::from(new.window.jitter_secs))
    .bind(new.missed_run)
    .bind(new.bot.trim())
    .bind(&id)
    .execute(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            AerieError::Invalid(format!("a routine or schedule named {name} already exists"))
        }
        other => AerieError::Storage(format!("routine schedule: {other}")),
    })?;
    let written = sqlx::query(
        "INSERT INTO routines (id, name, owner_user_id, bot, prompt, scope, write_scope, \
         reasoning_effort, deliver, budget_micros, schedule_id, failures, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 0, $12, $12)",
    )
    .bind(&id)
    .bind(name)
    .bind(new.owner.trim())
    .bind(new.bot.trim())
    .bind(new.prompt.trim())
    .bind(new.scope.trim())
    .bind(new.write_scope.trim())
    .bind(new.reasoning_effort.trim())
    .bind(deliver)
    .bind(new.budget_micros)
    .bind(&schedule_id)
    .bind(now)
    .execute(pool)
    .await;
    if let Err(error) = written {
        // The schedule row is not a routine on its own and would fire nothing; leaving it would be a
        // row the routine list never shows and the scheduler keeps reading.
        let cleanup = sqlx::query("DELETE FROM schedules WHERE id = $1")
            .bind(&schedule_id)
            .execute(pool)
            .await;
        let refusal = match error {
            sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                AerieError::Invalid(format!("a routine named {name} already exists"))
            }
            other => AerieError::Storage(format!("routine: {other}")),
        };
        return match cleanup {
            Ok(_) => Err(refusal),
            // The refusal is still the answer, but a half-written routine must be named rather than
            // left behind quietly.
            Err(cleanup) => Err(AerieError::Storage(format!(
                "{}; and the timing row {schedule_id} could not be removed: {cleanup}",
                refusal.message()
            ))),
        };
    }
    get(pool, name).await
}

/// Checks the delivery target now, not when a run has already spent its budget.
async fn check_deliver(pool: &AnyPool, deliver: &str) -> Result<()> {
    let deliver = deliver.trim();
    if deliver.is_empty() {
        return Ok(());
    }
    match crate::notification_channels::get(pool, deliver).await {
        Ok(channel) if channel.enabled => Ok(()),
        Ok(_) => Err(AerieError::Invalid(format!(
            "the notification channel {deliver:?} is disabled; enable it or name another"
        ))),
        Err(AerieError::NotFound(_)) => Err(AerieError::Invalid(format!(
            "the routine names the notification channel {deliver:?}, and no channel has that name"
        ))),
        Err(error) => Err(error),
    }
}

/// Edits an existing routine and the schedule row that times it.
///
/// The routine's identifier, name, owner, schedule linkage, state, and failure count are kept;
/// every editable field and the timing are replaced together in one transaction so a switch between
/// an interval and a cron expression never leaves a row the schedule CHECK refuses. The caller
/// computes `next_run_at` from the new timing with the hub's zone rules.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no routine has that name or identifier,
/// [`AerieError::Invalid`] for a field, delivery channel, or timing the store will not take, and
/// [`AerieError::Storage`] when the rows cannot be written.
pub async fn update(pool: &AnyPool, name: &str, edit: &UpdateRoutine<'_>) -> Result<Routine> {
    let existing = get(pool, name).await?;
    // Reuse the add-time rules for every field; the name and owner are the existing ones.
    let checked = NewRoutine {
        name: &existing.name,
        owner: &existing.owner,
        bot: edit.bot,
        prompt: edit.prompt,
        scope: edit.scope,
        write_scope: edit.write_scope,
        reasoning_effort: edit.reasoning_effort,
        deliver: edit.deliver,
        budget_micros: edit.budget_micros,
        spec: edit.spec.clone(),
        window: edit.window.clone(),
        missed_run: edit.missed_run,
        next_run_at: edit.next_run_at,
    };
    validate(&checked)?;
    check_deliver(pool, checked.deliver).await?;
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE schedules SET spec_kind = $2, interval_secs = $3, cron = $4, timezone = $5, \
         next_run_at = $6, window_start = $7, window_end = $8, days = $9, jitter_secs = $10, \
         missed_run = $11, bot = $12 WHERE id = $1",
    )
    .bind(&existing.schedule_id)
    .bind(match &checked.spec {
        Spec::Every { .. } => "every",
        Spec::Cron { .. } => "cron",
    })
    .bind(match &checked.spec {
        Spec::Every { interval_secs } => Some(*interval_secs),
        Spec::Cron { .. } => None,
    })
    .bind(match &checked.spec {
        Spec::Cron { text, .. } => Some(text.as_str()),
        Spec::Every { .. } => None,
    })
    .bind(match &checked.spec {
        Spec::Cron { timezone, .. } => Some(timezone.as_str()),
        Spec::Every { .. } => None,
    })
    .bind(checked.next_run_at)
    .bind(checked.window.start_minute.map(i64::from))
    .bind(checked.window.end_minute.map(i64::from))
    .bind(days_to_text(&checked.window.days))
    .bind(i64::from(checked.window.jitter_secs))
    .bind(checked.missed_run)
    .bind(checked.bot.trim())
    .execute(&mut *tx)
    .await
    .map_err(|error| AerieError::Storage(format!("routine schedule update: {error}")))?;
    sqlx::query(
        "UPDATE routines SET bot = $2, prompt = $3, scope = $4, write_scope = $5, \
         reasoning_effort = $6, deliver = $7, budget_micros = $8, updated_at = $9 WHERE id = $1",
    )
    .bind(&existing.id)
    .bind(checked.bot.trim())
    .bind(checked.prompt.trim())
    .bind(checked.scope.trim())
    .bind(checked.write_scope.trim())
    .bind(checked.reasoning_effort.trim())
    .bind(checked.deliver.trim())
    .bind(checked.budget_micros)
    .bind(now_unix())
    .execute(&mut *tx)
    .await
    .map_err(|error| AerieError::Storage(format!("routine update: {error}")))?;
    tx.commit().await?;
    get(pool, &existing.id).await
}

/// Writes the weekday list as a comma-separated string.
fn days_to_text(days: &[u8]) -> Option<String> {
    if days.is_empty() {
        return None;
    }
    Some(
        days.iter()
            .map(u8::to_string)
            .collect::<Vec<String>>()
            .join(","),
    )
}

/// Returns one routine by name or identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when nothing has that name or identifier.
pub async fn get(pool: &AnyPool, name_or_id: &str) -> Result<Routine> {
    let name_or_id = name_or_id.trim();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM routines WHERE name = $1 OR id = $1"
    )))
    .bind(name_or_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("routine {name_or_id}")))?;
    row_to_routine(&row)
}

/// Returns every routine, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Routine>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM routines ORDER BY name"
    )))
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_routine).collect()
}

/// Returns the routine whose timing row is this schedule, if it is one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn for_schedule(pool: &AnyPool, schedule_id: &str) -> Result<Option<Routine>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM routines WHERE schedule_id = $1"
    )))
    .bind(schedule_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_to_routine).transpose()
}

/// Pauses or resumes one routine, through its schedule row.
///
/// A resumed routine is due at `next_run_at`, which the caller computes the way the scheduler does,
/// so a pause of a week does not produce a run the moment it resumes.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown state and [`AerieError::NotFound`] for an unknown
/// routine.
pub async fn set_state(
    pool: &AnyPool,
    name: &str,
    state: &str,
    next_run_at: i64,
) -> Result<Routine> {
    let routine = get(pool, name).await?;
    schedules::set_state(pool, &schedule_name(&routine.name), state, next_run_at).await?;
    get(pool, &routine.id).await
}

/// Makes one routine due at the next scheduler tick.
///
/// This is the engine's own run-now: the timing row is set to due, and the tick fires the routine
/// through the same path a scheduled window takes. There is no second firing route.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown routine.
pub async fn run_now(pool: &AnyPool, name: &str) -> Result<Routine> {
    let routine = get(pool, name).await?;
    schedules::run_now(pool, &schedule_name(&routine.name)).await?;
    Ok(routine)
}

/// Removes one routine, its run records, and its timing row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown routine and [`AerieError::Storage`] when a delete
/// fails.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<()> {
    let routine = get(pool, name).await?;
    sqlx::query("DELETE FROM routine_runs WHERE routine_id = $1")
        .bind(&routine.id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM routines WHERE id = $1")
        .bind(&routine.id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM schedules WHERE id = $1")
        .bind(&routine.schedule_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Starts one run, unless this window already started one.
///
/// The idempotency key is `<routine id>:<planned time>` and is unique in the table, so two ticks
/// that see the same window — two hubs on one store, or a crash between the advance and the run —
/// cannot produce two runs. `None` means "this window was already claimed", and the caller returns
/// without calling the model.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails.
pub async fn start_run(
    pool: &AnyPool,
    routine_id: &str,
    planned_at: i64,
    now: i64,
) -> Result<Option<Run>> {
    let key = format!("{routine_id}:{planned_at}");
    let id = uuid::Uuid::new_v4().to_string();
    let result = sqlx::query(
        "INSERT INTO routine_runs (id, routine_id, idempotency_key, planned_at, started_at, state) \
         VALUES ($1, $2, $3, $4, $5, 'running') ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(&id)
    .bind(routine_id)
    .bind(&key)
    .bind(planned_at)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| AerieError::Storage(format!("routine run: {e}")))?;
    if result.rows_affected() == 0 {
        return Ok(None);
    }
    run(pool, &id).await.map(Some)
}

/// Returns one run by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no run has that identifier.
pub async fn run(pool: &AnyPool, id: &str) -> Result<Run> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {RUN_COLUMNS} FROM routine_runs WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("routine run {id}")))?;
    row_to_run(&row)
}

/// How a run ended: its state, what it spent, and what it produced.
pub struct Ending<'a> {
    /// `done`, `failed`, `refused`, or `skipped`.
    pub state: &'a str,
    /// The tokens the provider reported.
    pub tokens: i64,
    /// The cost those tokens carry, in micro-units.
    pub cost_micros: i64,
    /// The calls the loop made, as JSON.
    pub actions: &'a str,
    /// The assistant's final words.
    pub result: &'a str,
    /// Why a failed run failed.
    pub error: &'a str,
    /// The conversation the run wrote, or empty when it could not create one.
    pub conversation_id: &'a str,
    /// When it ended, in Unix seconds.
    pub now: i64,
}

/// Ends one run with what it cost and what it produced.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown state, and [`AerieError::Storage`] when the write
/// fails.
pub async fn finish_run(pool: &AnyPool, id: &str, ending: &Ending<'_>) -> Result<()> {
    if !STATES.contains(&ending.state) {
        return Err(AerieError::Invalid(format!(
            "{} is not a run state; use {}",
            ending.state,
            STATES.join(", ")
        )));
    }
    sqlx::query(
        "UPDATE routine_runs SET state = $1, tokens = $2, cost_micros = $3, actions = $4, \
         result = $5, error = $6, ended_at = $7, conversation_id = $8 WHERE id = $9",
    )
    .bind(ending.state)
    .bind(ending.tokens)
    .bind(ending.cost_micros)
    .bind(ending.actions)
    .bind(ending.result)
    .bind(ending.error)
    .bind(ending.now)
    .bind(ending.conversation_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Records whether the last run succeeded, and returns the new consecutive-failure count.
///
/// A `done` run resets the count; anything else grows it. Two in a row pauses the routine and alerts
/// the person (§7.15), which the runner does because the alert needs the hub's notification path.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn record_outcome(pool: &AnyPool, routine_id: &str, done: bool) -> Result<i64> {
    let failures: Option<i64> = sqlx::query_scalar(
        "UPDATE routines SET failures = CASE WHEN $2 THEN 0 ELSE failures + 1 END, \
         updated_at = $3 WHERE id = $1 RETURNING failures",
    )
    .bind(routine_id)
    .bind(i64::from(done))
    .bind(now_unix())
    .fetch_optional(pool)
    .await?;
    failures.ok_or_else(|| AerieError::NotFound(format!("routine {routine_id}")))
}

/// Returns a routine's runs, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn runs(pool: &AnyPool, routine_id: &str, limit: i64) -> Result<Vec<Run>> {
    let limit = limit.clamp(1, 500);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {RUN_COLUMNS} FROM routine_runs WHERE routine_id = $1 \
         ORDER BY started_at DESC, id DESC LIMIT $2"
    )))
    .bind(routine_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_run).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn spec() -> Spec {
        Spec::Cron {
            text: "0 9 * * *".to_owned(),
            timezone: "Europe/London".to_owned(),
        }
    }

    fn new<'a>(name: &'a str, prompt: &'a str) -> NewRoutine<'a> {
        NewRoutine {
            name,
            owner: "owner",
            bot: "planner",
            prompt,
            scope: "the release branch",
            write_scope: "",
            reasoning_effort: "",
            deliver: "",
            budget_micros: 5_000_000,
            spec: spec(),
            window: Window::default(),
            missed_run: "skip",
            next_run_at: 1_700_000_000,
        }
    }

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_routine_is_a_prompt_a_scope_a_schedule_and_a_cap() {
        let store = store().await;
        let mut morning = new("morning", "Summarise yesterday's commits");
        morning.reasoning_effort = "high";
        let routine = add(store.pool(), &morning).await.unwrap();
        assert_eq!(routine.name, "morning");
        assert_eq!(routine.prompt, "Summarise yesterday's commits");
        assert_eq!(routine.scope, "the release branch");
        assert_eq!(routine.write_scope, "", "read-only is the default");
        assert_eq!(routine.reasoning_effort, "high");
        assert_eq!(
            routine.deliver, "",
            "an empty destination is the inbox only"
        );
        assert_eq!(routine.budget_micros, 5_000_000);
        // The timing is the schedule engine's row, linked both ways.
        let schedule = schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(schedule.routine_id.as_deref(), Some(routine.id.as_str()));
        assert_eq!(schedule.name, "routine:morning");
        assert!(schedule.argv.is_empty(), "a routine fires the assistant");
        assert_eq!(schedule.missed_run, "skip");
        assert_eq!(
            schedule.spec,
            Spec::Cron {
                text: "0 9 * * *".to_owned(),
                timezone: "Europe/London".to_owned()
            }
        );
        // A routine's timing row is not in the ordinary schedule list.
        assert!(schedules::list(store.pool()).await.unwrap().is_empty());
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_routine_without_a_prompt_or_a_cap_is_refused_and_named() {
        let store = store().await;
        let mut blank = new("blank", "   ");
        blank.prompt = "   ";
        let error = add(store.pool(), &blank).await.unwrap_err();
        assert!(
            error.message().contains("needs a prompt"),
            "{}",
            error.message()
        );

        let mut free = new("free", "Look around");
        free.budget_micros = 0;
        let error = add(store.pool(), &free).await.unwrap_err();
        assert!(error.message().contains("budget"), "{}", error.message());

        let mut nameless = new("", "Look around");
        nameless.name = "";
        let error = add(store.pool(), &nameless).await.unwrap_err();
        assert!(error.message().contains("name"), "{}", error.message());
    }

    #[tokio::test]
    async fn catch_up_is_accepted_as_a_missed_run_policy() {
        let store = store().await;
        let mut catch_up = new("catch-up", "One");
        catch_up.missed_run = "catch_up";
        let routine = add(store.pool(), &catch_up).await.unwrap();
        let schedule = schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(schedule.missed_run, "catch_up");
        store.close().await;
    }

    #[tokio::test]
    async fn two_routines_with_one_name_are_refused_by_name() {
        let store = store().await;
        add(store.pool(), &new("digest", "One")).await.unwrap();
        let error = add(store.pool(), &new("digest", "Two")).await.unwrap_err();
        assert!(error.message().contains("digest"), "{}", error.message());
        // The refused second add left no timing row behind.
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_routine_that_names_a_missing_or_disabled_channel_is_refused_by_name() {
        let store = store().await;
        let mut missing = new("digest", "One");
        missing.deliver = "no-such-channel";
        let error = add(store.pool(), &missing).await.unwrap_err();
        assert!(
            error.message().contains("no-such-channel"),
            "the refusal must name the channel: {}",
            error.message()
        );
        assert!(
            error.message().contains("no channel"),
            "{}",
            error.message()
        );
        assert!(list(store.pool()).await.unwrap().is_empty());

        crate::notification_channels::add(
            store.pool(),
            &crate::notification_channels::NewChannel {
                name: "ops",
                kind: crate::notification_channels::Kind::Local,
                target: "local",
                username: None,
                recipient: None,
                secret_encrypted: None,
            },
        )
        .await
        .unwrap();
        crate::notification_channels::set_enabled(store.pool(), "ops", false)
            .await
            .unwrap();
        let mut disabled = new("digest", "One");
        disabled.deliver = "ops";
        let error = add(store.pool(), &disabled).await.unwrap_err();
        assert!(error.message().contains("ops"), "{}", error.message());
        assert!(error.message().contains("disabled"), "{}", error.message());

        crate::notification_channels::set_enabled(store.pool(), "ops", true)
            .await
            .unwrap();
        let mut enabled = new("digest", "One");
        enabled.deliver = "ops";
        let routine = add(store.pool(), &enabled).await.unwrap();
        assert_eq!(routine.deliver, "ops");
        store.close().await;
    }

    #[tokio::test]
    async fn one_window_starts_one_run_whatever_the_tick_count() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        let first = start_run(store.pool(), &routine.id, 1_700_000_000, 1_700_000_001)
            .await
            .unwrap();
        assert!(first.is_some(), "the first tick claims the window");
        let second = start_run(store.pool(), &routine.id, 1_700_000_000, 1_700_000_002)
            .await
            .unwrap();
        assert!(second.is_none(), "the same window is not a second run");
        assert_eq!(runs(store.pool(), &routine.id, 10).await.unwrap().len(), 1);

        // A different window is a different run.
        let third = start_run(store.pool(), &routine.id, 1_700_086_400, 1_700_086_401)
            .await
            .unwrap();
        assert!(third.is_some());
        assert_eq!(runs(store.pool(), &routine.id, 10).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_run_records_its_tokens_its_cost_and_its_result() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        let run = start_run(store.pool(), &routine.id, 10, 11)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.state, "running");
        finish_run(
            store.pool(),
            &run.id,
            &Ending {
                state: "done",
                tokens: 120,
                cost_micros: 4_500,
                actions: r#"[{"tool":"read_file","decision":"allowed"}]"#,
                result: "Nothing to report",
                error: "",
                conversation_id: "conversation-1",
                now: 20,
            },
        )
        .await
        .unwrap();
        let ended = runs(store.pool(), &routine.id, 1).await.unwrap();
        assert_eq!(ended[0].state, "done");
        assert_eq!(ended[0].tokens, 120);
        assert_eq!(ended[0].cost_micros, 4_500);
        assert_eq!(ended[0].result, "Nothing to report");
        assert_eq!(ended[0].ended_at, Some(20));
        assert!(ended[0].actions.contains("read_file"));
    }

    #[tokio::test]
    async fn two_failures_in_a_row_are_counted_and_a_success_clears_them() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        assert_eq!(
            record_outcome(store.pool(), &routine.id, false)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            record_outcome(store.pool(), &routine.id, false)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            record_outcome(store.pool(), &routine.id, true)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            record_outcome(store.pool(), &routine.id, false)
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn pause_and_resume_move_the_engine_row_and_run_now_makes_it_due() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        let paused = set_state(store.pool(), "digest", "paused", 0)
            .await
            .unwrap();
        assert_eq!(paused.id, routine.id);
        let schedule = schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(schedule.state, "paused");

        set_state(store.pool(), "digest", "active", 1_800_000_000)
            .await
            .unwrap();
        run_now(store.pool(), "digest").await.unwrap();
        let due = schedules::due(store.pool(), now_unix() + 5).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].routine_id.as_deref(), Some(routine.id.as_str()));
    }

    #[tokio::test]
    async fn editing_a_routine_replaces_fields_and_timing_and_keeps_its_identity() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        start_run(store.pool(), &routine.id, 10, 11).await.unwrap();
        record_outcome(store.pool(), &routine.id, false)
            .await
            .unwrap();
        set_state(store.pool(), "digest", "paused", 0)
            .await
            .unwrap();
        let edited = update(
            store.pool(),
            "digest",
            &UpdateRoutine {
                bot: "worker",
                prompt: "Two",
                scope: "the main branch",
                write_scope: "workspace_write",
                reasoning_effort: "high",
                deliver: "",
                budget_micros: 9_000_000,
                spec: Spec::Every {
                    interval_secs: 3600,
                },
                window: Window {
                    start_minute: Some(540),
                    end_minute: Some(1020),
                    days: vec![1, 2, 3, 4, 5],
                    jitter_secs: 30,
                },
                missed_run: "catch_up",
                next_run_at: 1_800_000_000,
            },
        )
        .await
        .unwrap();
        assert_eq!(edited.id, routine.id);
        assert_eq!(edited.name, "digest");
        assert_eq!(edited.owner, routine.owner);
        assert_eq!(edited.schedule_id, routine.schedule_id);
        assert_eq!(edited.failures, 1, "editing keeps the failure count");
        assert_eq!(edited.bot, "worker");
        assert_eq!(edited.prompt, "Two");
        assert_eq!(edited.scope, "the main branch");
        assert_eq!(edited.write_scope, "workspace_write");
        assert_eq!(edited.reasoning_effort, "high");
        assert_eq!(edited.budget_micros, 9_000_000);
        let schedule = schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(schedule.name, "routine:digest");
        assert_eq!(schedule.state, "paused", "editing does not resume it");
        assert_eq!(schedule.missed_run, "catch_up");
        assert_eq!(schedule.next_run_at, 1_800_000_000);
        assert_eq!(
            schedule.spec,
            Spec::Every {
                interval_secs: 3600
            }
        );
        assert_eq!(schedule.window.start_minute, Some(540));
        assert_eq!(schedule.window.days, vec![1, 2, 3, 4, 5]);
        assert_eq!(runs(store.pool(), &routine.id, 10).await.unwrap().len(), 1);
        assert_eq!(
            schedules::list(store.pool()).await.unwrap().len(),
            0,
            "the routine's timing row stays hidden from ordinary schedules"
        );

        // Switching back to cron updates the spec columns together under the schedule CHECK.
        let back = update(
            store.pool(),
            "digest",
            &UpdateRoutine {
                bot: "worker",
                prompt: "Three",
                scope: "",
                write_scope: "",
                reasoning_effort: "",
                deliver: "",
                budget_micros: 1_000,
                spec: spec(),
                window: Window::default(),
                missed_run: "skip",
                next_run_at: 1_900_000_000,
            },
        )
        .await
        .unwrap();
        assert_eq!(back.prompt, "Three");
        let schedule = schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert_eq!(schedule.spec, spec());

        let refused = update(
            store.pool(),
            "digest",
            &UpdateRoutine {
                bot: "worker",
                prompt: "Four",
                scope: "",
                write_scope: "",
                reasoning_effort: "",
                deliver: "",
                budget_micros: 1_000,
                spec: spec(),
                window: Window::default(),
                missed_run: "never",
                next_run_at: 1_900_000_000,
            },
        )
        .await;
        assert!(refused.is_err());
        let unchanged = get(store.pool(), "digest").await.unwrap();
        assert_eq!(unchanged.prompt, "Three", "a refused edit writes nothing");
        assert!(
            update(
                store.pool(),
                "missing",
                &UpdateRoutine {
                    bot: "worker",
                    prompt: "x",
                    scope: "",
                    write_scope: "",
                    reasoning_effort: "",
                    deliver: "",
                    budget_micros: 1_000,
                    spec: spec(),
                    window: Window::default(),
                    missed_run: "skip",
                    next_run_at: 1_900_000_000,
                },
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn removing_a_routine_removes_its_runs_and_its_timing_row() {
        let store = store().await;
        let routine = add(store.pool(), &new("digest", "One")).await.unwrap();
        start_run(store.pool(), &routine.id, 10, 11).await.unwrap();
        remove(store.pool(), "digest").await.unwrap();
        assert!(list(store.pool()).await.unwrap().is_empty());
        assert!(
            schedules::get(store.pool(), &routine.schedule_id)
                .await
                .is_err()
        );
    }
}
