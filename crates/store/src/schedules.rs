//! Interval schedules.
//!
//! A schedule is one row that says what to run, how often, and when it is next
//! due. The hub's scheduler reads the due rows, creates a task, and advances
//! `next_run_at` **before** it dispatches, so a crash between the two skips a
//! window instead of running it twice.
//!
//! A schedule never approves anything. The task it creates goes through the same
//! gate as one typed at the command line, so an R2 or R3 action with no approval
//! is refused at dispatch and the refusal is recorded. That is why the scheduler
//! builds a task rather than a job: it reuses the gate instead of duplicating it.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One interval schedule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Schedule {
    /// The identifier.
    pub id: String,
    /// The name, which is unique and is the handle the command line uses.
    pub name: String,
    /// The machine to run on, or `None` for any active machine.
    pub machine_id: Option<String>,
    /// The command.
    pub argv: Vec<String>,
    /// The container request: `None`, `Some("")` for the agent's default image,
    /// or `Some(image)`.
    pub container: Option<String>,
    /// The working directory.
    pub cwd: String,
    /// When it fires.
    pub spec: Spec,
    /// The hours and days it may fire in, and the jitter.
    pub window: Window,
    /// `active` or `paused`.
    pub state: String,
    /// When the next run is due, in Unix seconds.
    pub next_run_at: i64,
    /// When the last run was attempted.
    pub last_run_at: Option<i64>,
    /// How many runs were attempted.
    pub runs: i64,
    /// How many runs it may attempt, when the operator set a limit.
    pub max_runs: Option<i64>,
    /// What to do with a window that passed: `run_once`, `skip`, or `catch_up`.
    ///
    /// `catch_up` is a routine policy; a command schedule treats it as `run_once`.
    pub missed_run: String,
    /// How many runs in a row have failed.
    pub failures: i64,
    /// The task of the last attempt.
    pub last_task_id: Option<String>,
    /// The bot whose work this is, or empty for the installation's own.
    pub bot: String,
    /// The routine this row times, when it is a routine's row rather than a command's.
    ///
    /// A schedule with `Some` here has no argv to run: the scheduler calls the routine runner
    /// instead of creating a task. `None` is every schedule a person made.
    pub routine_id: Option<String>,
}

/// When inside the day a schedule may fire, and on which days.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Window {
    /// The first allowed minute of the day, from midnight. `None` means the whole
    /// day.
    pub start_minute: Option<u32>,
    /// The first minute that is no longer allowed. `None` means the whole day.
    pub end_minute: Option<u32>,
    /// Allowed weekdays, 0 for Sunday. Empty means every day.
    pub days: Vec<u8>,
    /// How many seconds a firing may be delayed, from zero.
    pub jitter_secs: u32,
}

impl Window {
    /// Returns true when the window allows every hour of every day, which is the
    /// default and needs no check.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.start_minute.is_none() && self.end_minute.is_none() && self.days.is_empty()
    }
}

/// When a schedule fires.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Spec {
    /// Every so many seconds.
    Every {
        /// The interval. It is positive.
        interval_secs: i64,
    },
    /// On a five-field cron expression, in an IANA time zone.
    Cron {
        /// The expression, as the operator wrote it.
        text: String,
        /// The IANA zone the wall clock is read in.
        timezone: String,
    },
}

/// The values needed to add a schedule.
pub struct NewSchedule<'a> {
    /// The name.
    pub name: &'a str,
    /// The bot whose work this is, or empty for the installation's own.
    pub bot: &'a str,
    /// The machine, or `None` for any active machine.
    pub machine_id: Option<&'a str>,
    /// The command.
    pub argv: &'a [String],
    /// The working directory.
    pub cwd: &'a str,
    /// When it fires.
    pub spec: Spec,
    /// The hours and days it may fire in, and the jitter.
    pub window: Window,
    /// The first time it is due, in Unix seconds. The caller computes it, because
    /// a cron expression needs the zone rules that live in the hub.
    pub next_run_at: i64,
    /// The container request, on the same terms as a job's.
    pub container: Option<&'a str>,
    /// How many runs it may attempt, when the operator set a limit.
    pub max_runs: Option<i64>,
    /// What to do with a window that passed: `run_once`, `skip`, or `catch_up`.
    ///
    /// `catch_up` is a routine policy; a command schedule treats it as `run_once`.
    pub missed_run: &'a str,
}

/// Checks every field of a new schedule that does not need the database.
fn check_new_schedule(new: &NewSchedule<'_>) -> Result<()> {
    if new.name.trim().is_empty() {
        return Err(AerieError::Invalid("a schedule needs a name".to_owned()));
    }
    check_spec(&new.spec)?;
    if new.argv.is_empty() {
        return Err(AerieError::Invalid("a schedule needs a command".to_owned()));
    }
    check_window(&new.window)?;
    if !matches!(new.missed_run, "run_once" | "skip" | "catch_up") {
        return Err(AerieError::Invalid(format!(
            "{} is not a missed-run policy; use run_once, skip, or catch_up",
            new.missed_run
        )));
    }
    if let Some(limit) = new.max_runs
        && limit <= 0
    {
        return Err(AerieError::Invalid(format!(
            "a max_runs of {limit} would stop the schedule before its first run"
        )));
    }
    Ok(())
}

/// Checks the interval, or the expression and zone, that decide when a schedule fires.
fn check_spec(spec: &Spec) -> Result<()> {
    if let Spec::Every { interval_secs } = spec
        && *interval_secs <= 0
    {
        return Err(AerieError::Invalid(
            "a schedule needs a positive interval".to_owned(),
        ));
    }
    if let Spec::Cron { text, timezone } = spec {
        if text.trim().is_empty() {
            return Err(AerieError::Invalid(
                "a cron schedule needs an expression".to_owned(),
            ));
        }
        if timezone.trim().is_empty() {
            return Err(AerieError::Invalid(
                "a cron schedule needs a time zone".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Checks the hours, days, and jitter a schedule may fire in.
fn check_window(window: &Window) -> Result<()> {
    if let (Some(start), Some(end)) = (window.start_minute, window.end_minute) {
        if start >= end {
            return Err(AerieError::Invalid(format!(
                "the window ends at minute {end}, which is not after its start at {start}; \
                 a window that crosses midnight would need two schedules"
            )));
        }
        if end > 1440 {
            return Err(AerieError::Invalid(format!(
                "the window ends at minute {end}, which is past the end of the day"
            )));
        }
    }
    if window.jitter_secs > 900 {
        return Err(AerieError::Invalid(format!(
            "a jitter of {} seconds is more than the 900 a schedule allows",
            window.jitter_secs
        )));
    }
    Ok(())
}

/// Adds one schedule, due one interval from now.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the interval is not positive or the name
/// is empty, and [`AerieError::Storage`] when the name is taken or the write
/// fails.
pub async fn create(pool: &AnyPool, new: &NewSchedule<'_>) -> Result<Schedule> {
    check_new_schedule(new)?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let argv_json = serde_json::to_string(new.argv)
        .map_err(|e| AerieError::Storage(format!("schedule argv: {e}")))?;
    sqlx::query(
        "INSERT INTO schedules (id, name, machine_id, argv_json, cwd, spec_kind, interval_secs, \
         cron, timezone, next_run_at, created_at, container, container_image, \
         window_start, window_end, days, jitter_secs, max_runs, missed_run, bot) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)",
    )
    .bind(&id)
    .bind(new.name)
    .bind(new.machine_id)
    .bind(&argv_json)
    .bind(new.cwd)
    .bind(spec_kind(&new.spec))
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
    .bind(i64::from(new.container.is_some()))
    .bind(new.container.unwrap_or(""))
    .bind(new.window.start_minute.map(i64::from))
    .bind(new.window.end_minute.map(i64::from))
    .bind(days_to_text(&new.window.days))
    .bind(i64::from(new.window.jitter_secs))
    .bind(new.max_runs)
    .bind(new.missed_run)
    .bind(new.bot.trim())
    .execute(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            AerieError::Invalid(format!("a schedule named {} already exists", new.name))
        }
        other => AerieError::Storage(format!("schedule: {other}")),
    })?;
    get_by_name(pool, new.name).await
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

/// Reads the weekday list back.
fn days_from_text(text: Option<&str>) -> Vec<u8> {
    let Some(text) = text else {
        return Vec::new();
    };
    text.split(',')
        .filter_map(|part| part.trim().parse::<u8>().ok())
        .filter(|day| *day <= 6)
        .collect()
}

/// The stored name of a spec kind.
fn spec_kind(spec: &Spec) -> &'static str {
    match spec {
        Spec::Every { .. } => "every",
        Spec::Cron { .. } => "cron",
    }
}

/// Reads a row into a schedule.
fn row_to_schedule(row: &sqlx::any::AnyRow) -> Result<Schedule> {
    let argv_json: String = row.try_get("argv_json")?;
    let argv: Vec<String> = serde_json::from_str(&argv_json)
        .map_err(|e| AerieError::Storage(format!("schedule argv: {e}")))?;
    let container: i64 = row.try_get("container")?;
    let kind: String = row.try_get("spec_kind")?;
    let spec = match kind.as_str() {
        "cron" => Spec::Cron {
            text: row.try_get("cron")?,
            timezone: row.try_get("timezone")?,
        },
        _ => Spec::Every {
            interval_secs: row.try_get("interval_secs")?,
        },
    };
    let days: Option<String> = row.try_get("days")?;
    let jitter: i64 = row.try_get("jitter_secs")?;
    Ok(Schedule {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        bot: row.try_get("bot")?,
        machine_id: row.try_get("machine_id")?,
        argv,
        container: (container == 1)
            .then(|| row.try_get::<Option<String>, _>("container_image"))
            .transpose()?
            .map(|image| image.unwrap_or_default()),
        cwd: row.try_get("cwd")?,
        spec,
        window: Window {
            start_minute: row
                .try_get::<Option<i64>, _>("window_start")?
                .map(|v| v as u32),
            end_minute: row
                .try_get::<Option<i64>, _>("window_end")?
                .map(|v| v as u32),
            days: days_from_text(days.as_deref()),
            jitter_secs: jitter as u32,
        },
        state: row.try_get("state")?,
        next_run_at: row.try_get("next_run_at")?,
        last_run_at: row.try_get("last_run_at")?,
        runs: row.try_get("runs")?,
        max_runs: row.try_get("max_runs")?,
        missed_run: row.try_get("missed_run")?,
        failures: row.try_get("failures")?,
        last_task_id: row.try_get("last_task_id")?,
        routine_id: row.try_get("routine_id")?,
    })
}

/// Returns one schedule by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn get_by_name(pool: &AnyPool, name: &str) -> Result<Schedule> {
    let row = sqlx::query("SELECT * FROM schedules WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("schedule {name}")))?;
    row_to_schedule(&row)
}

/// Returns one schedule by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that identifier.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Schedule> {
    let row = sqlx::query("SELECT * FROM schedules WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("schedule {id}")))?;
    row_to_schedule(&row)
}

/// Returns every schedule, in name order.
///
/// A routine's timing row is not here: it has no command, it is not a schedule a person made, and
/// listing it would offer a row that cannot be run as one. `routines::list` is the surface for those.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Schedule>> {
    let rows = sqlx::query("SELECT * FROM schedules WHERE routine_id IS NULL ORDER BY name")
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_schedule).collect()
}

/// Returns the active schedules that are due at `now`, in due order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn due(pool: &AnyPool, now: i64) -> Result<Vec<Schedule>> {
    let rows = sqlx::query(
        "SELECT * FROM schedules WHERE state = 'active' AND next_run_at <= $1 \
         ORDER BY next_run_at, name",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_schedule).collect()
}

/// Records that a run was attempted now, and sets the next due time.
///
/// The next time comes from the caller, because a cron expression needs the zone
/// rules that live in the hub. It is computed from the attempt, not from the
/// previous due time: a schedule whose window was missed because no machine was
/// connected does not fire twice to catch up. A routine with `catch_up` is the one
/// exception, and the scheduler fires each owed window through this same call.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn advance(
    pool: &AnyPool,
    id: &str,
    now: i64,
    next_run_at: i64,
    task_id: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE schedules SET next_run_at = $1, last_run_at = $2, \
         runs = runs + 1, last_task_id = COALESCE($3, last_task_id) WHERE id = $4",
    )
    .bind(next_run_at)
    .bind(now)
    .bind(task_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Pauses or resumes one schedule.
///
/// A resumed schedule is due one interval from now, so a pause of a week does not
/// produce a run the moment it resumes.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the state is unknown, and
/// [`AerieError::NotFound`] when no schedule has that name.
pub async fn set_state(
    pool: &AnyPool,
    name: &str,
    state: &str,
    next_run_at: i64,
) -> Result<Schedule> {
    if !matches!(state, "active" | "paused") {
        return Err(AerieError::Invalid(format!(
            "{state} is not a schedule state; use active or paused"
        )));
    }
    let result = sqlx::query(
        "UPDATE schedules SET state = $1, \
         next_run_at = CASE WHEN $2 = 'active' THEN $3 ELSE next_run_at END \
         WHERE name = $4",
    )
    .bind(state)
    .bind(state)
    .bind(next_run_at)
    .bind(name)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("schedule {name}")));
    }
    get_by_name(pool, name).await
}

/// Counts one failed run against a schedule, unless that task was counted before.
///
/// Returns the number of consecutive failures after the count. The task identifier
/// is recorded so the same task, which is visible on more than one tick, counts
/// once.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read or the write fails.
pub async fn record_failure(pool: &AnyPool, id: &str, task_id: &str) -> Result<i64> {
    let counted: Option<Option<String>> =
        sqlx::query_scalar("SELECT last_counted_task FROM schedules WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let Some(counted) = counted else {
        return Err(AerieError::NotFound(format!("schedule {id}")));
    };
    if counted.as_deref() == Some(task_id) {
        let failures: i64 = sqlx::query_scalar("SELECT failures FROM schedules WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?;
        return Ok(failures);
    }
    sqlx::query(
        "UPDATE schedules SET failures = failures + 1, last_counted_task = $1 WHERE id = $2",
    )
    .bind(task_id)
    .bind(id)
    .execute(pool)
    .await?;
    let failures: i64 = sqlx::query_scalar("SELECT failures FROM schedules WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(failures)
}

/// Clears the failure count, because a run succeeded.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn clear_failures(pool: &AnyPool, id: &str, task_id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE schedules SET failures = 0, last_counted_task = $1 WHERE id = $2 \
         AND (last_counted_task IS NULL OR last_counted_task != $3)",
    )
    .bind(task_id)
    .bind(id)
    .bind(task_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Makes one schedule due now, without touching its interval.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn run_now(pool: &AnyPool, name: &str) -> Result<Schedule> {
    let now = now_unix();
    let result = sqlx::query("UPDATE schedules SET next_run_at = $1 WHERE name = $2")
        .bind(now)
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("schedule {name}")));
    }
    get_by_name(pool, name).await
}

/// Whether one bot may create and manage its own unattended work (ADR 0065).
///
/// The default is **off**: a bot with no row has not been opted in. The setting
/// grants no other authority, and the tool gate still decides every action.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the row cannot be read.
pub async fn may_manage(pool: &AnyPool, bot: &str) -> Result<bool> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let allowed: Option<i64> =
        sqlx::query_scalar("SELECT may_manage FROM bot_schedule_settings WHERE bot_id = $1")
            .bind(&bot.id)
            .fetch_optional(pool)
            .await?;
    Ok(allowed == Some(1))
}

/// Opts one bot in to managing its own schedule, or opts it out.
///
/// Opting out deletes the row, so "off" has one spelling and a bot nobody opted
/// in has nothing to read. The caller audits the change; this never grants a
/// tool, and every call still goes through the gate.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no bot has that name or id, and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set_may_manage(pool: &AnyPool, bot: &str, allowed: bool) -> Result<bool> {
    let bot = crate::bots::resolve(pool, bot).await?;
    if allowed {
        sqlx::query(
            "INSERT INTO bot_schedule_settings (bot_id, may_manage, updated_at) VALUES ($1, 1, $2) \
             ON CONFLICT (bot_id) DO UPDATE SET may_manage = 1, updated_at = excluded.updated_at",
        )
        .bind(&bot.id)
        .bind(now_unix())
        .execute(pool)
        .await?;
    } else {
        sqlx::query("DELETE FROM bot_schedule_settings WHERE bot_id = $1")
            .bind(&bot.id)
            .execute(pool)
            .await?;
    }
    Ok(allowed)
}

/// Removes one schedule.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<()> {
    let result = sqlx::query("DELETE FROM schedules WHERE name = $1")
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("schedule {name}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn argv() -> Vec<String> {
        vec!["date".to_owned()]
    }

    async fn add(store: &Store, name: &str, spec: Spec, next_run_at: i64) -> Schedule {
        let argv = argv();
        create(
            store.pool(),
            &NewSchedule {
                name,
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec,
                window: Window::default(),
                next_run_at,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await
        .unwrap()
    }

    fn every(seconds: i64) -> Spec {
        Spec::Every {
            interval_secs: seconds,
        }
    }

    #[tokio::test]
    async fn a_schedule_keeps_the_spec_it_was_given() {
        let store = Store::open_memory().await.unwrap();
        let interval = add(&store, "hourly", every(3600), 1000).await;
        assert_eq!(interval.spec, every(3600));
        assert_eq!(interval.next_run_at, 1000);
        assert_eq!(interval.state, "active");

        let cron = add(
            &store,
            "mornings",
            Spec::Cron {
                text: "0 9 * * 1-5".to_owned(),
                timezone: "Europe/Berlin".to_owned(),
            },
            2000,
        )
        .await;
        assert_eq!(
            cron.spec,
            Spec::Cron {
                text: "0 9 * * 1-5".to_owned(),
                timezone: "Europe/Berlin".to_owned(),
            }
        );
        // A row read back is the row written, including the kind.
        let read = get(store.pool(), &cron.id).await.unwrap();
        assert_eq!(read, cron);
        store.close().await;
    }

    #[tokio::test]
    async fn a_schedule_is_due_at_the_time_the_caller_computed() {
        let store = Store::open_memory().await.unwrap();
        let created = add(&store, "hourly", every(3600), 1000).await;
        assert!(
            due(store.pool(), 999).await.unwrap().is_empty(),
            "a schedule is not due before its time"
        );
        assert_eq!(due(store.pool(), 1000).await.unwrap(), vec![created]);
        store.close().await;
    }

    #[tokio::test]
    async fn advancing_sets_the_next_time_from_the_caller_and_counts_the_run() {
        let store = Store::open_memory().await.unwrap();
        let created = add(&store, "often", every(60), 1000).await;
        advance(store.pool(), &created.id, 5000, 5060, Some("task-1"))
            .await
            .unwrap();
        let after = get(store.pool(), &created.id).await.unwrap();
        assert_eq!(after.next_run_at, 5060);
        assert_eq!(after.last_run_at, Some(5000));
        assert_eq!(after.runs, 1);
        assert_eq!(after.last_task_id.as_deref(), Some("task-1"));
        // A skip keeps the task it already had.
        advance(store.pool(), &created.id, 5100, 5160, None)
            .await
            .unwrap();
        let after = get(store.pool(), &created.id).await.unwrap();
        assert_eq!(after.last_task_id.as_deref(), Some("task-1"));
        assert_eq!(after.runs, 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_paused_schedule_is_not_due_and_resuming_sets_its_window() {
        let store = Store::open_memory().await.unwrap();
        let created = add(&store, "paused one", every(60), 1000).await;
        let paused = set_state(store.pool(), "paused one", "paused", 0)
            .await
            .unwrap();
        assert_eq!(paused.state, "paused");
        assert_eq!(paused.next_run_at, 1000, "a pause keeps the window");
        assert!(due(store.pool(), 10_000).await.unwrap().is_empty());
        let resumed = set_state(store.pool(), "paused one", "active", 20_000)
            .await
            .unwrap();
        assert_eq!(resumed.next_run_at, 20_000);
        assert!(resumed.next_run_at > created.next_run_at);
        store.close().await;
    }

    #[tokio::test]
    async fn a_nameless_or_specless_schedule_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let argv = argv();
        let nameless = create(
            store.pool(),
            &NewSchedule {
                name: "  ",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(60),
                window: Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await;
        assert!(nameless.is_err(), "a schedule needs a name");
        let zero = create(
            store.pool(),
            &NewSchedule {
                name: "zero",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(0),
                window: Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await;
        assert!(zero.is_err(), "a schedule needs a positive interval");
        let no_zone = create(
            store.pool(),
            &NewSchedule {
                name: "no zone",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: Spec::Cron {
                    text: "0 9 * * *".to_owned(),
                    timezone: "  ".to_owned(),
                },
                window: Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await;
        assert!(no_zone.is_err(), "a cron schedule needs a time zone");
        store.close().await;
    }

    #[tokio::test]
    async fn catch_up_is_accepted_as_a_missed_run_policy() {
        let store = Store::open_memory().await.unwrap();
        let argv = argv();
        let created = create(
            store.pool(),
            &NewSchedule {
                name: "routine policy",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(60),
                window: Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "catch_up",
            },
        )
        .await
        .unwrap();
        assert_eq!(created.missed_run, "catch_up");
        // The scheduler owns the routine-only behaviour; the store keeps the value.
        let read = get(store.pool(), &created.id).await.unwrap();
        assert_eq!(read.missed_run, "catch_up");
        store.close().await;
    }

    #[tokio::test]
    async fn schedule_management_is_off_until_a_person_opts_the_bot_in() {
        let store = Store::open_memory().await.unwrap();
        let bot = crate::bots::default_bot(store.pool()).await.unwrap();
        // No row is the default, and it means off.
        assert!(!may_manage(store.pool(), &bot.name).await.unwrap());
        assert!(set_may_manage(store.pool(), &bot.name, true).await.unwrap());
        assert!(may_manage(store.pool(), &bot.name).await.unwrap());
        assert!(
            !set_may_manage(store.pool(), &bot.name, false)
                .await
                .unwrap()
        );
        assert!(
            !may_manage(store.pool(), &bot.name).await.unwrap(),
            "opting out removes the row, so off has one spelling"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_duplicate_name_is_refused_and_says_which_name() {
        let store = Store::open_memory().await.unwrap();
        add(&store, "twice", every(60), 0).await;
        let argv = argv();
        let error = create(
            store.pool(),
            &NewSchedule {
                name: "twice",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(60),
                window: Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error}").contains("twice"),
            "the refusal must name the schedule: {error}"
        );
        store.close().await;
    }
}
