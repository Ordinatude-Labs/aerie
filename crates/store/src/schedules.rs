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
use sqlx::{Row, SqlitePool};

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
    /// `active` or `paused`.
    pub state: String,
    /// When the next run is due, in Unix seconds.
    pub next_run_at: i64,
    /// When the last run was attempted.
    pub last_run_at: Option<i64>,
    /// How many runs were attempted.
    pub runs: i64,
    /// The task of the last attempt.
    pub last_task_id: Option<String>,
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
    /// The machine, or `None` for any active machine.
    pub machine_id: Option<&'a str>,
    /// The command.
    pub argv: &'a [String],
    /// The working directory.
    pub cwd: &'a str,
    /// When it fires.
    pub spec: Spec,
    /// The first time it is due, in Unix seconds. The caller computes it, because
    /// a cron expression needs the zone rules that live in the hub.
    pub next_run_at: i64,
    /// The container request, on the same terms as a job's.
    pub container: Option<&'a str>,
}

/// Adds one schedule, due one interval from now.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the interval is not positive or the name
/// is empty, and [`AerieError::Storage`] when the name is taken or the write
/// fails.
pub async fn create(pool: &SqlitePool, new: &NewSchedule<'_>) -> Result<Schedule> {
    if new.name.trim().is_empty() {
        return Err(AerieError::Invalid("a schedule needs a name".to_owned()));
    }
    if let Spec::Every { interval_secs } = &new.spec
        && *interval_secs <= 0
    {
        return Err(AerieError::Invalid(
            "a schedule needs a positive interval".to_owned(),
        ));
    }
    if let Spec::Cron { text, timezone } = &new.spec {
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
    if new.argv.is_empty() {
        return Err(AerieError::Invalid("a schedule needs a command".to_owned()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let argv_json = serde_json::to_string(new.argv)
        .map_err(|e| AerieError::Storage(format!("schedule argv: {e}")))?;
    sqlx::query(
        "INSERT INTO schedules (id, name, machine_id, argv_json, cwd, spec_kind, interval_secs, \
         cron, timezone, next_run_at, created_at, container, container_image) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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

/// The stored name of a spec kind.
fn spec_kind(spec: &Spec) -> &'static str {
    match spec {
        Spec::Every { .. } => "every",
        Spec::Cron { .. } => "cron",
    }
}

/// Reads a row into a schedule.
fn row_to_schedule(row: &sqlx::sqlite::SqliteRow) -> Result<Schedule> {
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
    Ok(Schedule {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        machine_id: row.try_get("machine_id")?,
        argv,
        container: (container == 1)
            .then(|| row.try_get::<Option<String>, _>("container_image"))
            .transpose()?
            .map(|image| image.unwrap_or_default()),
        cwd: row.try_get("cwd")?,
        spec,
        state: row.try_get("state")?,
        next_run_at: row.try_get("next_run_at")?,
        last_run_at: row.try_get("last_run_at")?,
        runs: row.try_get("runs")?,
        last_task_id: row.try_get("last_task_id")?,
    })
}

/// Returns one schedule by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn get_by_name(pool: &SqlitePool, name: &str) -> Result<Schedule> {
    let row = sqlx::query("SELECT * FROM schedules WHERE name = ?")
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
pub async fn get(pool: &SqlitePool, id: &str) -> Result<Schedule> {
    let row = sqlx::query("SELECT * FROM schedules WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("schedule {id}")))?;
    row_to_schedule(&row)
}

/// Returns every schedule, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Schedule>> {
    let rows = sqlx::query("SELECT * FROM schedules ORDER BY name")
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_schedule).collect()
}

/// Returns the active schedules that are due at `now`, in due order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn due(pool: &SqlitePool, now: i64) -> Result<Vec<Schedule>> {
    let rows = sqlx::query(
        "SELECT * FROM schedules WHERE state = 'active' AND next_run_at <= ? \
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
/// connected does not fire twice to catch up. A catch-up policy is a later change.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn advance(
    pool: &SqlitePool,
    id: &str,
    now: i64,
    next_run_at: i64,
    task_id: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE schedules SET next_run_at = ?, last_run_at = ?, \
         runs = runs + 1, last_task_id = COALESCE(?, last_task_id) WHERE id = ?",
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
    pool: &SqlitePool,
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
        "UPDATE schedules SET state = ?, \
         next_run_at = CASE WHEN ? = 'active' THEN ? ELSE next_run_at END \
         WHERE name = ?",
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

/// Makes one schedule due now, without touching its interval.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn run_now(pool: &SqlitePool, name: &str) -> Result<Schedule> {
    let now = now_unix();
    let result = sqlx::query("UPDATE schedules SET next_run_at = ? WHERE name = ?")
        .bind(now)
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("schedule {name}")));
    }
    get_by_name(pool, name).await
}

/// Removes one schedule.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no schedule has that name.
pub async fn remove(pool: &SqlitePool, name: &str) -> Result<()> {
    let result = sqlx::query("DELETE FROM schedules WHERE name = ?")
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
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec,
                next_run_at,
                container: None,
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
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(60),
                next_run_at: 0,
                container: None,
            },
        )
        .await;
        assert!(nameless.is_err(), "a schedule needs a name");
        let zero = create(
            store.pool(),
            &NewSchedule {
                name: "zero",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(0),
                next_run_at: 0,
                container: None,
            },
        )
        .await;
        assert!(zero.is_err(), "a schedule needs a positive interval");
        let no_zone = create(
            store.pool(),
            &NewSchedule {
                name: "no zone",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: Spec::Cron {
                    text: "0 9 * * *".to_owned(),
                    timezone: "  ".to_owned(),
                },
                next_run_at: 0,
                container: None,
            },
        )
        .await;
        assert!(no_zone.is_err(), "a cron schedule needs a time zone");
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
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: every(60),
                next_run_at: 0,
                container: None,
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
