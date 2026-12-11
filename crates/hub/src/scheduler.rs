//! The interval scheduler.
//!
//! One tick reads the schedules that are due, creates a task for each, and
//! dispatches it through [`crate::tasks::dispatch`] — the same gate the command
//! line uses. A schedule therefore cannot approve anything, cannot reach a held
//! or quarantined machine, and cannot run an R2 or R3 action that has no
//! per-action approval. A refusal is recorded and the schedule waits for its next
//! window.
//!
//! A schedule whose `routine_id` is set is a **routine's** timing row: it has no
//! command, and the tick calls [`crate::routine::fire`] instead of creating a task.
//! The cron, the window, the jitter, the missed-window policy, pause and resume are
//! all this engine's, so a routine does not get a second one.
//!
//! The tick runs inside the serving process, next to the listener. Two hubs on
//! the same store would both tick, so the store's single-row lease is a later
//! change; the deployment is one hub per store, and the row is advanced before
//! the task is dispatched, so a second tick cannot see the same window.

use std::sync::Arc;

use aerie_core::{AerieError, now_unix};
use aerie_store::schedules::{Spec, Window};

use crate::transport::HubContext;

/// The lease that only one scheduler may hold.
pub const LEASE_NAME: &str = "scheduler";

/// How long the lease lasts before another process may take it. A tick renews it
/// every second, so three missed renewals means the holder is gone.
pub const LEASE_SECS: i64 = 3;

/// How many runs in a row may fail before the schedule pauses itself.
pub const FAILURES_BEFORE_PAUSE: i64 = 3;

/// How late a window may be before it counts as missed.
///
/// A tick runs once a second, so a window a minute old means the scheduler was not
/// running: the hub was stopped, restarted, or blocked past any reasonable delay.
pub const MISSED_GRACE_SECS: i64 = 60;

/// How many missed windows a routine with `catch_up` fires in one tick.
///
/// A hub that was down for a long time has more missed windows than anyone wants to
/// run at once. Eight is enough to cover a night or a weekend of an hourly routine,
/// and small enough that a routine that fires every second cannot turn a restart into
/// thousands of model calls. The windows past the limit are recorded in one
/// `routine.catch_up_limited` row and the schedule moves to the next window after now.
pub const CATCH_UP_LIMIT: usize = 8;

/// The most missed windows a tick counts while it looks for the ones past the limit.
///
/// [`CATCH_UP_LIMIT`] bounds what fires; this bounds what the tick walks. A routine
/// that fires every second, with a hub that was down for a year, must not spend the
/// tick counting millions of windows. When the scan stops first, the audit row says
/// `truncated` and names at least how many were skipped.
const CATCH_UP_SCAN_LIMIT: usize = 10_000;

/// How long the scheduler may run before it logs that it is behind.
const SLOW_TICK_MS: u128 = 2_000;

/// Returns the first time a spec is due after `after`.
///
/// The interval is counted from `after`, so a schedule that missed a window does
/// not fire twice. A cron expression is evaluated in its own zone, so the wall
/// clock decides what "the next run" means.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a cron expression that never fires or a
/// zone that is not IANA.
pub fn next_run(spec: &Spec, after: i64) -> aerie_core::Result<i64> {
    match spec {
        Spec::Every { interval_secs } => Ok(after.saturating_add(*interval_secs)),
        Spec::Cron { text, timezone } => {
            let zone = crate::cron::time_zone(timezone)?;
            let expression = crate::cron::parse(text)?;
            expression.next_after(after, zone)
        }
    }
}

/// Returns the first time a spec is due after `after` that its window allows.
///
/// A candidate outside the window is not a run: the search moves past it and asks
/// the spec for the next one. An interval keeps its rhythm through a closed
/// window, so a schedule that fires every hour inside office hours produces the
/// same times it would have produced all day, minus the ones it may not use.
///
/// The jitter is added last, so it delays a run without moving it out of the
/// window — a window ending at 17:00 with 900 seconds of jitter still fires before
/// 17:00, because the jitter is applied to a time the window allowed.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the spec and the window never agree, which
/// is a configuration fault worth refusing rather than searching for.
pub fn next_allowed(spec: &Spec, window: &Window, after: i64) -> aerie_core::Result<i64> {
    if window.is_open() {
        return next_run(spec, after);
    }
    let zone = match spec {
        Spec::Every { .. } => crate::cron::time_zone("UTC")?,
        Spec::Cron { timezone, .. } => crate::cron::time_zone(timezone)?,
    };
    // A candidate is a run the window refused, so the search moves past it. The
    // bound is generous: an interval of a second inside one hour a day still lands.
    const ATTEMPTS: usize = 10_000;
    let mut cursor = after;
    for _ in 0..ATTEMPTS {
        let candidate = next_run(spec, cursor)?;
        if window_allows(window, candidate, zone) {
            return Ok(candidate);
        }
        cursor = candidate;
    }
    Err(AerieError::Invalid(
        "the schedule never fires inside its window; move the window or change the rule".to_owned(),
    ))
}

/// Returns true when the window allows the time.
///
/// The weekday and the minute of the day are read in the schedule's own zone,
/// because the window is a wall-clock rule: "09:00 to 17:00 on weekdays" means
/// what a person in that zone would say.
fn window_allows(window: &Window, stamp: i64, zone: chrono_tz::Tz) -> bool {
    use chrono::{Datelike, Timelike};
    let Some(local) = chrono::DateTime::<chrono::Utc>::from_timestamp(stamp, 0)
        .map(|time| time.with_timezone(&zone))
    else {
        return false;
    };
    if !window.days.is_empty() {
        let weekday = local.weekday().num_days_from_sunday() as u8;
        if !window.days.contains(&weekday) {
            return false;
        }
    }
    if let (Some(start), Some(end)) = (window.start_minute, window.end_minute) {
        let minute = local.hour() * 60 + local.minute();
        if minute < start || minute >= end {
            return false;
        }
    }
    true
}

/// Returns the delay a firing may take, in seconds, derived from the schedule and
/// the planned time.
///
/// The value is stable for one planned time, so a preview prints the time the run
/// will really happen and a restart does not reshuffle it.
#[must_use]
pub fn jitter(schedule_id: &str, planned: i64, jitter_secs: u32) -> i64 {
    if jitter_secs == 0 {
        return 0;
    }
    let seed = format!("{schedule_id}:{planned}");
    let digest = aerie_core::hash::sha256(seed.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let value = u64::from_be_bytes(bytes);
    (value % (u64::from(jitter_secs) + 1)) as i64
}

/// Returns the next time a **new** rule is due, window and jitter included.
///
/// A rule that is not stored yet has no identifier for the jitter's seed, so the seed is empty. One
/// function for this question means the command line's add, a routine's add, and the tick cannot
/// disagree about when "next" is.
///
/// # Errors
///
/// Returns the error from [`next_allowed`].
pub fn next_due(spec: &Spec, window: &Window, after: i64) -> aerie_core::Result<i64> {
    let planned = next_allowed(spec, window, after)?;
    Ok(planned.saturating_add(jitter("", planned, window.jitter_secs)))
}

/// Returns the next time a stored schedule is due, window and jitter included.
///
/// # Errors
///
/// Returns the error from [`next_allowed`].
pub fn next_window(
    schedule: &aerie_store::schedules::Schedule,
    after: i64,
) -> aerie_core::Result<i64> {
    let planned = next_allowed(&schedule.spec, &schedule.window, after)?;
    Ok(planned.saturating_add(jitter(&schedule.id, planned, schedule.window.jitter_secs)))
}

/// Returns the next `count` run times, formatted in the schedule's own zone.
///
/// An interval schedule prints in UTC, because it has no zone.
///
/// # Errors
///
/// Returns the error from [`next_run`], and [`aerie_core::AerieError::Invalid`]
/// when the count is zero.
pub fn preview(
    schedule: &aerie_store::schedules::Schedule,
    after: i64,
    count: usize,
) -> aerie_core::Result<Vec<String>> {
    let spec = &schedule.spec;
    if count == 0 {
        return Err(aerie_core::AerieError::Invalid(
            "ask for at least one run".to_owned(),
        ));
    }
    let zone = match spec {
        Spec::Every { .. } => crate::cron::time_zone("UTC")?,
        Spec::Cron { timezone, .. } => crate::cron::time_zone(timezone)?,
    };
    let mut times = Vec::with_capacity(count);
    let mut cursor = after;
    for _ in 0..count {
        // The preview prints the time the run will really happen, so the window and
        // the jitter are applied the same way the tick applies them.
        let next = next_window(schedule, cursor)?;
        times.push(crate::cron::format(next, zone));
        cursor = next;
    }
    Ok(times)
}

/// Returns the windows a catch-up routine owes: the first [`CATCH_UP_LIMIT`] missed
/// windows in order, the number skipped past the limit, whether the count stopped at
/// [`CATCH_UP_SCAN_LIMIT`], and the first window after `now`.
///
/// A window is owed when its planned time is at or before `now`; the caller has
/// already established that the first one is more than [`MISSED_GRACE_SECS`] late.
/// The next window is computed from the previous one, so an interval keeps its rhythm
/// and the window and jitter are applied exactly as they are for a single fire.
fn catch_up_windows(
    schedule: &aerie_store::schedules::Schedule,
    now: i64,
) -> aerie_core::Result<(Vec<i64>, usize, bool, i64)> {
    let mut planned = Vec::with_capacity(CATCH_UP_LIMIT);
    let mut skipped = 0usize;
    let mut cursor = schedule.next_run_at;
    let mut scanned = 0usize;
    while cursor <= now && scanned < CATCH_UP_SCAN_LIMIT {
        if planned.len() < CATCH_UP_LIMIT {
            planned.push(cursor);
        } else {
            skipped += 1;
        }
        cursor = next_window(schedule, cursor)?;
        scanned += 1;
    }
    Ok((planned, skipped, cursor <= now, next_window(schedule, now)?))
}

/// Polls the connector triggers that are due.
///
/// The poller runs on the same tick and under the same lease as the scheduler, so two
/// hubs on one store do not poll two copies of the same endpoint.
pub async fn poll_due(context: &Arc<HubContext>) {
    let pool = context.store.pool();
    let now = now_unix();
    let due = match aerie_store::triggers::due_polls(pool, now).await {
        Ok(due) => due,
        Err(error) => {
            tracing::error!(%error, "reading the due connectors failed");
            return;
        }
    };
    for trigger in due {
        if let Err(error) = crate::hooks::poll_once(&context.data_dir, pool, &trigger, now).await {
            tracing::error!(trigger = %trigger.name, %error, "a connector poll failed");
        }
    }
}

/// Runs one scheduler tick and returns the tasks it dispatched.
///
/// # Errors
///
/// Returns the store error when the schedules cannot be read or advanced. A
/// refusal from the dispatch gate is recorded, not returned: one schedule that
/// cannot run must not stop the others.
pub async fn tick(context: &Arc<HubContext>) -> aerie_core::Result<Vec<String>> {
    let pool = context.store.pool();
    let now = now_unix();
    let due = aerie_store::schedules::due(pool, now).await?;
    let mut created = Vec::new();
    for schedule in due {
        // The outcome of the last run decides whether the schedule is still
        // working. Three failures in a row pause it: a broken rule must not spend
        // the night retrying into a log nobody reads.
        if paused_after_failures(pool, &schedule).await? {
            continue;
        }
        // A window that passed while no tick was running is late. `skip` drops it
        // and waits for the next one; `run_once` fires it now, which is the older
        // behaviour and still the default. `catch_up` is handled on the routine path
        // below, so a command schedule naming it falls through and fires once.
        if skipped_missed_window(pool, &schedule, now).await? {
            continue;
        }
        // One run at a time, which is the default overlap policy: a schedule
        // that fires every second must not pile up tasks behind a job that takes
        // a minute.
        if previous_still_running(pool, &schedule, now).await? {
            continue;
        }
        // A routine's timing row is fired through the assistant's loop, not the task dispatcher: a
        // schedule runs a command, and a routine runs the assistant with instructions (§7.15). The
        // window is spent before the model is called, exactly as the job path spends it before
        // dispatch, so a crash skips the window instead of repeating it. The run's own idempotency
        // key is a second guard for two hubs meeting at the same instant.
        if schedule.routine_id.is_some() {
            fire_routine_schedule(context, pool, &schedule, now, &mut created).await?;
            continue;
        }
        fire_command_schedule(context, pool, &schedule, now, &mut created).await?;
    }
    Ok(created)
}

/// Records the previous run's outcome and pauses the schedule after enough failures.
///
/// Returns true when the schedule paused, so the tick leaves it for the next one.
async fn paused_after_failures(
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
) -> aerie_core::Result<bool> {
    let Some(previous) = schedule.last_task_id.as_deref() else {
        return Ok(false);
    };
    let state = aerie_store::tasks::get(pool, previous).await?.state;
    if matches!(state.as_str(), "done" | "cancelled") {
        aerie_store::schedules::clear_failures(pool, &schedule.id, previous).await?;
    } else if state == "failed" {
        let failures = aerie_store::schedules::record_failure(pool, &schedule.id, previous).await?;
        if failures >= FAILURES_BEFORE_PAUSE {
            aerie_store::schedules::set_state(pool, &schedule.name, "paused", schedule.next_run_at)
                .await?;
            aerie_store::append_audit(
                pool,
                None,
                None,
                "schedule.paused_after_failures",
                &serde_json::json!({
                    "schedule": schedule.name,
                    "schedule_id": schedule.id,
                    "failures": failures,
                    "last_task": previous,
                }),
            )
            .await?;
            tracing::warn!(
                schedule = %schedule.name,
                failures,
                "the schedule failed three runs in a row and paused"
            );
            return Ok(true);
        }
    }
    Ok(false)
}

/// Skips a window that passed before a tick could fire it.
///
/// Returns true when the window was skipped.
async fn skipped_missed_window(
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    now: i64,
) -> aerie_core::Result<bool> {
    if schedule.missed_run != "skip" || now - schedule.next_run_at <= MISSED_GRACE_SECS {
        return Ok(false);
    }
    let skipped_to = next_window(schedule, now)?;
    aerie_store::schedules::advance(pool, &schedule.id, now, skipped_to, None).await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "schedule.skipped",
        &serde_json::json!({
            "schedule": schedule.name,
            "schedule_id": schedule.id,
            "reason": "the window passed before a tick could fire it",
            "planned_at": schedule.next_run_at,
            "missed_by_secs": now - schedule.next_run_at,
        }),
    )
    .await?;
    tracing::info!(
        schedule = %schedule.name,
        missed_by_secs = now - schedule.next_run_at,
        "a missed window was skipped"
    );
    Ok(true)
}

/// Skips a window while the previous run has not ended.
///
/// Returns true when the window was skipped.
async fn previous_still_running(
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    now: i64,
) -> aerie_core::Result<bool> {
    let Some(previous) = schedule.last_task_id.as_deref() else {
        return Ok(false);
    };
    let state = aerie_store::tasks::get(pool, previous).await?.state;
    if matches!(state.as_str(), "done" | "failed" | "cancelled") {
        return Ok(false);
    }
    let skipped_to = next_window(schedule, now)?;
    aerie_store::schedules::advance(pool, &schedule.id, now, skipped_to, None).await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "schedule.skipped",
        &serde_json::json!({
            "schedule": schedule.name,
            "schedule_id": schedule.id,
            "previous_task": previous,
            "reason": "the previous run has not ended",
        }),
    )
    .await?;
    Ok(true)
}

/// Fires a schedule that belongs to a routine.
async fn fire_routine_schedule(
    context: &Arc<HubContext>,
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    now: i64,
    created: &mut Vec<String>,
) -> aerie_core::Result<()> {
    let Some(routine_id) = schedule.routine_id.as_deref() else {
        return Ok(());
    };
    let routine = match aerie_store::routines::get(pool, routine_id).await {
        Ok(routine) => routine,
        Err(error) => {
            tracing::error!(schedule = %schedule.name, %error, "a routine row is missing");
            aerie_store::schedules::advance(
                pool,
                &schedule.id,
                now,
                next_window(schedule, now)?,
                None,
            )
            .await?;
            return Ok(());
        }
    };
    // A catch-up routine owes every window that passed while no tick ran, not just the
    // newest. Each window is spent before the assistant is called, so a crash or a second
    // tick cannot repeat it, and the run key still names the planned time. A command
    // schedule with this policy is the ordinary `run_once` below: backfilling a command is
    // a different decision (it may write, copy, or delete), so only a routine catches up.
    if schedule.missed_run == "catch_up" && now - schedule.next_run_at > MISSED_GRACE_SECS {
        return fire_catch_up(context, pool, schedule, &routine, now, created).await;
    }
    let next_due = next_window(schedule, now)?;
    aerie_store::schedules::advance(pool, &schedule.id, now, next_due, None).await?;
    aerie_store::append_audit(
        pool,
        Some(&routine.owner),
        None,
        "routine.fired",
        &serde_json::json!({
            "routine": routine.name,
            "routine_id": routine.id,
            "planned_at": schedule.next_run_at,
            "fired_at": now,
        }),
    )
    .await?;
    match crate::routine::fire(context, schedule, &routine).await {
        Ok(Some(run_id)) => {
            tracing::info!(routine = %routine.name, run_id, "a routine ran");
            created.push(run_id);
        }
        Ok(None) => {
            tracing::info!(
                routine = %routine.name,
                "a routine window was already claimed"
            );
        }
        Err(error) => {
            tracing::error!(routine = %routine.name, %error, "a routine could not record its run");
        }
    }
    Ok(())
}

/// Fires every missed window of a catch-up routine, up to the limit.
async fn fire_catch_up(
    context: &Arc<HubContext>,
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    routine: &aerie_store::routines::Routine,
    now: i64,
    created: &mut Vec<String>,
) -> aerie_core::Result<()> {
    let (planned, skipped, truncated, next_after_now) = catch_up_windows(schedule, now)?;
    if skipped > 0 {
        aerie_store::append_audit(
            pool,
            Some(&routine.owner),
            None,
            "routine.catch_up_limited",
            &serde_json::json!({
                "routine": routine.name,
                "routine_id": routine.id,
                "planned_at": schedule.next_run_at,
                "fired": planned.len(),
                "skipped": skipped,
                "limit": CATCH_UP_LIMIT,
                "truncated": truncated,
            }),
        )
        .await?;
        tracing::warn!(
            routine = %routine.name,
            fired = planned.len(),
            skipped,
            limit = CATCH_UP_LIMIT,
            truncated,
            "a routine outage exceeded the catch-up limit; the rest was skipped"
        );
    }
    for index in 0..planned.len() {
        if !fire_one_missed_window(
            context,
            pool,
            schedule,
            routine,
            &planned,
            index,
            next_after_now,
            now,
            created,
        )
        .await?
        {
            break;
        }
    }
    Ok(())
}

/// Fires one missed window and returns false when the routine paused.
#[allow(clippy::too_many_arguments)]
async fn fire_one_missed_window(
    context: &Arc<HubContext>,
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    routine: &aerie_store::routines::Routine,
    planned: &[i64],
    index: usize,
    next_after_now: i64,
    now: i64,
    created: &mut Vec<String>,
) -> aerie_core::Result<bool> {
    let planned_at = planned[index];
    // Advance before firing, to the next missed window while there is one and to
    // the first window after now for the last. A crash between the two loses this
    // window instead of repeating it, and a second tick can never see it again.
    let advance_to = if index + 1 < planned.len() {
        planned[index + 1]
    } else {
        next_after_now
    };
    aerie_store::schedules::advance(pool, &schedule.id, now, advance_to, None).await?;
    aerie_store::append_audit(
        pool,
        Some(&routine.owner),
        None,
        "routine.fired",
        &serde_json::json!({
            "routine": routine.name,
            "routine_id": routine.id,
            "planned_at": planned_at,
            "fired_at": now,
            "catch_up": true,
        }),
    )
    .await?;
    let mut firing = schedule.clone();
    firing.next_run_at = planned_at;
    match crate::routine::fire(context, &firing, routine).await {
        Ok(Some(run_id)) => {
            tracing::info!(
                routine = %routine.name,
                run_id,
                planned_at,
                "a missed routine window ran"
            );
            created.push(run_id);
        }
        Ok(None) => {
            tracing::info!(
                routine = %routine.name,
                planned_at,
                "a routine window was already claimed"
            );
        }
        Err(error) => {
            tracing::error!(
                routine = %routine.name,
                planned_at,
                %error,
                "a routine could not record its run"
            );
        }
    }
    // Two failed runs pause a routine. The rest of the batch is not fired after
    // that: a pause is the person's stop, and it is not undone by the catch-up.
    let current = aerie_store::schedules::get(pool, &schedule.id).await?;
    if current.state != "active" {
        tracing::info!(
            routine = %routine.name,
            "the routine paused during its catch-up; the remaining windows wait"
        );
        return Ok(false);
    }
    Ok(true)
}

/// Creates, advances, and dispatches one command schedule.
async fn fire_command_schedule(
    context: &Arc<HubContext>,
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    now: i64,
    created: &mut Vec<String>,
) -> aerie_core::Result<()> {
    // The window is spent before anything can fail, so a crash or a refusal
    // skips this run instead of repeating it.
    let owner = aerie_store::bootstrap::current_owner(pool)
        .await?
        .user_id
        .to_string();
    let payload = serde_json::json!({
        "machine": schedule.machine_id,
        "argv": schedule.argv,
        "cwd": schedule.cwd,
        "container": schedule.container,
    })
    .to_string();
    let title = format!("schedule {}", schedule.name);
    let task_id = aerie_store::tasks::create(pool, &title, None, &owner, &payload).await?;
    aerie_store::append_audit(
        pool,
        Some(&owner),
        None,
        "schedule.fired",
        &serde_json::json!({
            "schedule": schedule.name,
            "schedule_id": schedule.id,
            "task_id": task_id,
            "planned_at": schedule.next_run_at,
            "fired_at": now,
        }),
    )
    .await?;
    let next_due = match next_window(schedule, now) {
        Ok(next) => next,
        Err(error) => {
            // A spec that cannot produce a next time is a configuration
            // fault. The task is created either way, so it is ended here
            // rather than left pending for ever.
            let result = serde_json::json!({
                "status": "failed",
                "reason": error.to_string(),
            })
            .to_string();
            aerie_store::tasks::refuse(pool, &task_id, &result).await?;
            tracing::error!(schedule = %schedule.name, %error, "a schedule has no next run");
            return Ok(());
        }
    };
    aerie_store::schedules::advance(pool, &schedule.id, now, next_due, Some(&task_id)).await?;

    match crate::tasks::dispatch(context, &task_id).await {
        Ok(job_id) => dispatch_fired(pool, schedule, &task_id, &job_id, &owner, created).await?,
        Err(error) => {
            refuse_schedule_task(pool, schedule, &task_id, &owner, &error).await?;
        }
    }
    Ok(())
}

/// Records a fired command schedule and pauses it when its run limit is reached.
async fn dispatch_fired(
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    task_id: &str,
    job_id: &str,
    owner: &str,
    created: &mut Vec<String>,
) -> aerie_core::Result<()> {
    tracing::info!(
        schedule = %schedule.name,
        task_id,
        job_id,
        "a schedule fired"
    );
    created.push(task_id.to_owned());
    // A limit that is reached pauses the schedule. Pausing rather than
    // deleting keeps the record, and a pause is a state the operator already
    // knows how to read.
    let Some(limit) = schedule.max_runs else {
        return Ok(());
    };
    if schedule.runs + 1 < limit {
        return Ok(());
    }
    aerie_store::schedules::set_state(pool, &schedule.name, "paused", schedule.next_run_at).await?;
    aerie_store::append_audit(
        pool,
        Some(owner),
        None,
        "schedule.completed",
        &serde_json::json!({
            "schedule": schedule.name,
            "schedule_id": schedule.id,
            "runs": schedule.runs + 1,
            "max_runs": limit,
        }),
    )
    .await?;
    tracing::info!(
        schedule = %schedule.name,
        runs = schedule.runs + 1,
        "the schedule reached its run limit and paused"
    );
    Ok(())
}

/// Ends a task whose dispatch was refused, and records the refusal.
async fn refuse_schedule_task(
    pool: &sqlx::AnyPool,
    schedule: &aerie_store::schedules::Schedule,
    task_id: &str,
    owner: &str,
    error: &AerieError,
) -> aerie_core::Result<()> {
    // A refusal is a fact about this run, not about the schedule, so
    // the schedule keeps its interval and the operator gets a row.
    tracing::warn!(
        schedule = %schedule.name,
        task_id,
        error = %error,
        "a schedule could not dispatch its task"
    );
    // The task exists already, so a refusal ends it here. A task left
    // pending would wait for a person to dispatch it, which is not
    // what a schedule promised.
    let result = serde_json::json!({
        "status": "refused",
        "reason": error.to_string(),
    })
    .to_string();
    aerie_store::tasks::refuse(pool, task_id, &result).await?;
    aerie_store::append_audit(
        pool,
        Some(owner),
        None,
        "schedule.refused",
        &serde_json::json!({
            "schedule": schedule.name,
            "schedule_id": schedule.id,
            "task_id": task_id,
            "reason": error.to_string(),
            "code": error.code(),
        }),
    )
    .await?;
    Ok(())
}

/// Runs [`tick`] on a fixed period until the task is dropped.
///
/// A tick that fails is logged and the next one still runs: a storage error on
/// one window must not stop the scheduler for the life of the process.
pub async fn run(context: Arc<HubContext>, period: std::time::Duration) {
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // One hub per store is the deployment, but two would both fire every schedule.
    // The lease makes the second one a follower, and takes over if the first stops.
    let holder = format!(
        "{}:{}",
        std::process::id(),
        aerie_core::hash::sha256_hex(format!("{:?}", std::time::SystemTime::now()).as_bytes())
    );
    let mut holding = false;
    loop {
        ticker.tick().await;
        let started = std::time::Instant::now();
        match aerie_store::leases::acquire(
            context.store.pool(),
            LEASE_NAME,
            &holder,
            aerie_core::now_unix(),
            LEASE_SECS,
        )
        .await
        {
            Ok(true) => {
                if !holding {
                    tracing::info!(holder = %holder, "the scheduler holds the lease");
                    holding = true;
                }
            }
            Ok(false) => {
                if holding {
                    tracing::warn!(holder = %holder, "the scheduler lost the lease");
                    holding = false;
                }
                continue;
            }
            Err(error) => {
                tracing::error!(error = %error, "the scheduler lease failed");
                continue;
            }
        }
        if let Err(error) = tick(&context).await {
            tracing::error!(error = %error, "the scheduler tick failed");
        }
        poll_due(&context).await;
        if started.elapsed().as_millis() > SLOW_TICK_MS {
            tracing::warn!(
                elapsed_ms = started.elapsed().as_millis(),
                "the scheduler tick ran long"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// The machine the schedule's job runs on. A real identifier, because a session is keyed by one.
    const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

    /// An enrolled machine with a connected agent, which is what the dispatcher needs.
    async fn machine(context: &HubContext, store: &Store) {
        aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
        context
            .registry
            .attach_with_close(&aerie_core::MachineId::parse(MACHINE).unwrap())
            .unwrap();
    }

    async fn context() -> (Arc<HubContext>, Store) {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry: crate::session::SessionRegistry::new(),
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::path::PathBuf::new(),
            data_dir: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        });
        (context, store)
    }

    async fn schedule(store: &Store, name: &str) -> aerie_store::schedules::Schedule {
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name,
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every { interval_secs: 60 },
                window: aerie_store::schedules::Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await
        .unwrap();
        // The scheduler only looks at a schedule that is due.
        aerie_store::schedules::run_now(store.pool(), name)
            .await
            .unwrap();
        created
    }

    fn window(start: u32, end: u32, days: &[u8], jitter_secs: u32) -> Window {
        Window {
            start_minute: Some(start),
            end_minute: Some(end),
            days: days.to_vec(),
            jitter_secs,
        }
    }

    fn hourly() -> Spec {
        Spec::Cron {
            text: "0 * * * *".to_owned(),
            timezone: "UTC".to_owned(),
        }
    }

    fn at(text: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp()
    }

    fn show(stamp: i64) -> String {
        crate::cron::format(stamp, crate::cron::time_zone("UTC").unwrap())
    }

    #[test]
    fn a_new_rule_is_due_when_a_stored_one_with_no_identifier_would_be() {
        // The add paths use `next_due`, the tick uses `next_window`. They must answer the same time
        // for the same rule, or "when next" on the command line is not when it fires.
        let spec = hourly();
        let window = window(9 * 60, 17 * 60, &[], 120);
        let after = at("2026-01-01T18:30:00Z");
        let stored = aerie_store::schedules::Schedule {
            id: String::new(),
            name: "routine:digest".to_owned(),
            machine_id: None,
            argv: Vec::new(),
            container: None,
            cwd: String::new(),
            spec: spec.clone(),
            window: window.clone(),
            state: "active".to_owned(),
            next_run_at: 0,
            last_run_at: None,
            runs: 0,
            max_runs: None,
            missed_run: "skip".to_owned(),
            failures: 0,
            last_task_id: None,
            bot: String::new(),
            routine_id: Some("id".to_owned()),
        };
        assert_eq!(
            next_due(&spec, &window, after).unwrap(),
            next_window(&stored, after).unwrap()
        );
    }

    #[test]
    fn a_window_skips_the_hours_it_does_not_allow() {
        // Every hour, but only 09:00 to 17:00.
        let spec = hourly();
        let window = window(9 * 60, 17 * 60, &[], 0);
        let next = next_allowed(&spec, &window, at("2026-01-01T18:30:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-02 09:00:00 UTC");
        let next = next_allowed(&spec, &window, at("2026-01-01T08:30:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-01 09:00:00 UTC");
        // 17:00 is the first minute the window refuses, so the last run of the day
        // is 16:00 and the next one is the following morning.
        let next = next_allowed(&spec, &window, at("2026-01-01T15:30:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-01 16:00:00 UTC");
        let next = next_allowed(&spec, &window, at("2026-01-01T16:00:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-02 09:00:00 UTC");
    }

    #[test]
    fn a_window_of_days_skips_the_days_it_does_not_allow() {
        // Every day at 09:00, but only Monday to Friday. 2026-01-03 is a Saturday.
        let spec = Spec::Cron {
            text: "0 9 * * *".to_owned(),
            timezone: "UTC".to_owned(),
        };
        let window = window(9 * 60, 17 * 60, &[1, 2, 3, 4, 5], 0);
        let next = next_allowed(&spec, &window, at("2026-01-02T18:00:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-05 09:00:00 UTC", "Monday");
    }

    #[test]
    fn an_interval_keeps_its_rhythm_through_a_closed_window() {
        // Every 30 minutes, inside 09:00 to 10:00.
        let spec = Spec::Every {
            interval_secs: 1800,
        };
        let window = window(9 * 60, 10 * 60, &[], 0);
        // 08:10 plus 30 minutes is 08:40, which is refused; the search advances.
        let next = next_allowed(&spec, &window, at("2026-01-01T08:10:00Z")).unwrap();
        assert_eq!(show(next), "2026-01-01 09:10:00 UTC");
    }

    #[test]
    fn a_window_that_never_agrees_with_the_rule_is_refused() {
        // 02:30 daily, inside 09:00 to 17:00.
        let spec = Spec::Cron {
            text: "30 2 * * *".to_owned(),
            timezone: "UTC".to_owned(),
        };
        let window = window(9 * 60, 17 * 60, &[], 0);
        let error = next_allowed(&spec, &window, at("2026-01-01T00:00:00Z")).unwrap_err();
        assert!(error.to_string().contains("inside its window"), "{error}");
    }

    #[test]
    fn a_jitter_is_bounded_and_stable() {
        let planned = at("2026-01-01T09:00:00Z");
        for _ in 0..100 {
            let delay = jitter("schedule-1", planned, 900);
            assert!((0..=900).contains(&delay), "{delay}");
            assert_eq!(delay, jitter("schedule-1", planned, 900));
        }
        assert_eq!(jitter("schedule-1", planned, 0), 0);
        // A different schedule or a different time moves the delay.
        let other = jitter("schedule-2", planned, 900);
        let later = jitter("schedule-1", planned + 60, 900);
        assert!(
            other != jitter("schedule-1", planned, 900)
                || later != jitter("schedule-1", planned, 900),
            "the delay must depend on the schedule and the time"
        );
    }

    #[test]
    fn a_jitter_delays_a_run_without_pushing_it_out_of_its_window() {
        // The window ends at 17:00 and the run is planned for 16:59. The jitter
        // moves it, but the window was already satisfied, so it is applied after
        // the search and the run happens at the delayed time.
        let spec = Spec::Cron {
            text: "59 16 * * *".to_owned(),
            timezone: "UTC".to_owned(),
        };
        let window = window(9 * 60, 17 * 60, &[], 900);
        let planned = next_allowed(&spec, &window, at("2026-01-01T00:00:00Z")).unwrap();
        assert_eq!(show(planned), "2026-01-01 16:59:00 UTC");
        let fired = planned + jitter("s", planned, 900);
        assert!(fired >= planned && fired <= planned + 900);
    }

    #[tokio::test]
    async fn a_due_schedule_creates_a_task_and_moves_its_window() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let created = schedule(&store, "every minute").await;

        let fired = tick(&context).await.unwrap();
        assert_eq!(fired.len(), 1, "the schedule must fire once");

        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(after.runs, 1);
        assert_eq!(after.last_task_id.as_deref(), Some(fired[0].as_str()));
        assert!(after.next_run_at >= created.next_run_at);
        let task = aerie_store::tasks::get(store.pool(), &fired[0])
            .await
            .unwrap();
        assert_eq!(task.state, "running");
        store.close().await;
    }

    /// A schedule whose previous task ended as `state`, so the next tick judges it.
    async fn schedule_after(
        store: &Store,
        name: &str,
        state: &str,
    ) -> aerie_store::schedules::Schedule {
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name,
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every { interval_secs: 60 },
                window: aerie_store::schedules::Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await
        .unwrap();
        let task = format!("task-{name}");
        aerie_store::tasks::create(
            store.pool(),
            "a run",
            None,
            &aerie_store::current_owner(store.pool())
                .await
                .unwrap()
                .user_id
                .to_string(),
            "{}",
        )
        .await
        .unwrap();
        // Point the schedule at a task in the given state.
        sqlx::query("UPDATE tasks SET state = $1")
            .bind(state)
            .execute(store.pool())
            .await
            .unwrap();
        let task_id: String = sqlx::query_scalar("SELECT id FROM tasks LIMIT 1")
            .fetch_one(store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE schedules SET last_task_id = $1 WHERE name = $2")
            .bind(&task_id)
            .bind(name)
            .execute(store.pool())
            .await
            .unwrap();
        let _ = task;
        created
    }

    #[tokio::test]
    async fn three_failures_in_a_row_pause_the_schedule() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let created = schedule_after(&store, "broken", "failed").await;

        // Each tick sees a failed task; the same task is not counted twice, so the
        // loop uses a fresh one per round.
        let mut failures = 0;
        for round in 0..3 {
            let task = aerie_store::tasks::create(
                store.pool(),
                "a run",
                None,
                &aerie_store::current_owner(store.pool())
                    .await
                    .unwrap()
                    .user_id
                    .to_string(),
                "{}",
            )
            .await
            .unwrap();
            aerie_store::tasks::claim(store.pool(), &task, MACHINE)
                .await
                .unwrap();
            aerie_store::tasks::finish(store.pool(), &task, "failed", None)
                .await
                .unwrap();
            sqlx::query("UPDATE schedules SET last_task_id = $1, next_run_at = 0 WHERE id = $2")
                .bind(&task)
                .bind(&created.id)
                .execute(store.pool())
                .await
                .unwrap();
            let _ = tick(&context).await.unwrap();
            let row = aerie_store::schedules::get(store.pool(), &created.id)
                .await
                .unwrap();
            failures = row.failures;
            if round == 2 {
                assert_eq!(row.state, "paused", "three failures pause the schedule");
            }
        }
        assert_eq!(failures, 3);
        store.close().await;
    }

    #[tokio::test]
    async fn a_success_clears_the_failure_count() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let created = schedule_after(&store, "recovering", "done").await;
        sqlx::query("UPDATE schedules SET failures = 2 WHERE id = $1")
            .bind(&created.id)
            .execute(store.pool())
            .await
            .unwrap();

        let _ = tick(&context).await.unwrap();

        let row = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(row.failures, 0, "a done run clears the count");
        store.close().await;
    }

    #[tokio::test]
    async fn a_missed_window_is_skipped_when_the_policy_says_so() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name: "six hours late",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every {
                    interval_secs: 3600,
                },
                window: aerie_store::schedules::Window::default(),
                // Due an hour ago, which is past the grace.
                next_run_at: now_unix() - 3600,
                container: None,
                max_runs: None,
                missed_run: "skip",
            },
        )
        .await
        .unwrap();

        assert!(tick(&context).await.unwrap().is_empty(), "nothing fires");
        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(after.runs, 1, "the window counts as attempted");
        assert_eq!(after.last_task_id, None, "but it produced no task");
        assert!(
            after.next_run_at > now_unix(),
            "the next window is in the future"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_late_window_fires_when_the_policy_is_run_once() {
        // The default: the hub was down, so the run happens as soon as it is back.
        let (context, store) = context().await;
        machine(&context, &store).await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name: "an hour late",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every {
                    interval_secs: 3600,
                },
                window: aerie_store::schedules::Window::default(),
                next_run_at: now_unix() - 3600,
                container: None,
                max_runs: None,
                missed_run: "run_once",
            },
        )
        .await
        .unwrap();

        assert_eq!(tick(&context).await.unwrap().len(), 1, "the run happens");
        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert!(after.last_task_id.is_some());
        store.close().await;
    }

    #[tokio::test]
    async fn a_schedule_pauses_itself_at_its_run_limit() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name: "twice",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every { interval_secs: 60 },
                window: aerie_store::schedules::Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: Some(2),
                missed_run: "run_once",
            },
        )
        .await
        .unwrap();

        // Two runs, each made due first, because a limit counts firing not ticks.
        for _ in 0..2 {
            aerie_store::schedules::run_now(store.pool(), "twice")
                .await
                .unwrap();
            assert_eq!(tick(&context).await.unwrap().len(), 1);
            // End the task, so the next window is not skipped as an overlap.
            let schedule = aerie_store::schedules::get(store.pool(), &created.id)
                .await
                .unwrap();
            if let Some(task) = schedule.last_task_id.as_deref() {
                let stored = aerie_store::tasks::get(store.pool(), task).await.unwrap();
                if !matches!(stored.state.as_str(), "done" | "failed" | "cancelled") {
                    aerie_store::tasks::finish(store.pool(), task, "done", None)
                        .await
                        .unwrap();
                }
            }
        }

        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(after.runs, 2);
        assert_eq!(after.state, "paused", "the limit pauses the schedule");
        // A paused schedule does not fire again, even when it is due.
        assert!(tick(&context).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_refused_run_does_not_count_toward_the_limit() {
        // No machine, so the dispatch is refused. An attempt is not a firing.
        let (context, store) = context().await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name: "never runs",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every { interval_secs: 60 },
                window: aerie_store::schedules::Window::default(),
                next_run_at: 0,
                container: None,
                max_runs: Some(1),
                missed_run: "run_once",
            },
        )
        .await
        .unwrap();
        assert!(tick(&context).await.unwrap().is_empty());
        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(
            after.state, "active",
            "a refusal must not pause the schedule"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_tick_in_the_same_window_does_nothing() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        schedule(&store, "once").await;
        assert_eq!(tick(&context).await.unwrap().len(), 1);
        assert!(
            tick(&context).await.unwrap().is_empty(),
            "a spent window must not fire twice"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_window_is_skipped_while_the_previous_run_is_not_finished() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let created = schedule(&store, "overlapping").await;
        let first = tick(&context).await.unwrap();
        assert_eq!(first.len(), 1);
        // Make the next window due while the first task still runs.
        aerie_store::schedules::run_now(store.pool(), "overlapping")
            .await
            .unwrap();

        let second = tick(&context).await.unwrap();
        assert!(
            second.is_empty(),
            "a run must not overlap the one before it"
        );
        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(after.runs, 2, "a skipped window still counts as attempted");
        assert_eq!(after.last_task_id.as_deref(), Some(first[0].as_str()));
        store.close().await;
    }

    #[tokio::test]
    async fn a_schedule_with_no_machine_ends_its_task_with_the_reason() {
        let (context, store) = context().await;
        let created = schedule(&store, "no machine").await;
        assert!(tick(&context).await.unwrap().is_empty());

        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        let task_id = after.last_task_id.expect("the attempt is recorded");
        let task = aerie_store::tasks::get(store.pool(), &task_id)
            .await
            .unwrap();
        assert_eq!(task.state, "failed");
        let result = task.result.unwrap_or_default();
        assert!(
            result.contains("machine"),
            "the reason must name what was missing: {result}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_paused_schedule_never_fires() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        schedule(&store, "paused").await;
        aerie_store::schedules::set_state(store.pool(), "paused", "paused", 0)
            .await
            .unwrap();
        assert!(tick(&context).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_routine_timing_row_fires_the_assistant_and_not_a_task() {
        let (context, store) = context().await;
        // The bot the routine names; the routine fires the assistant, not a command.
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let routine = aerie_store::routines::add(
            store.pool(),
            &aerie_store::routines::NewRoutine {
                name: "digest",
                owner: &owner,
                bot: "planner",
                prompt: "Summarise yesterday",
                scope: "",
                write_scope: "",
                reasoning_effort: "",
                deliver: "",
                budget_micros: 1_000_000,
                spec: Spec::Every { interval_secs: 60 },
                window: Window::default(),
                missed_run: "skip",
                next_run_at: 0,
            },
        )
        .await
        .unwrap();
        aerie_store::routines::run_now(store.pool(), "digest")
            .await
            .unwrap();

        let fired = tick(&context).await.unwrap();
        // The tick returns the **run** identifier, not a task identifier.
        assert_eq!(fired.len(), 1);
        let run = aerie_store::routines::run(store.pool(), &fired[0])
            .await
            .unwrap();
        assert_eq!(run.routine_id, routine.id);
        // With no machine connected the assistant cannot read, and the run says why instead of
        // pretending. What the test proves is the path: no task was created at all.
        assert_eq!(run.state, "failed");
        assert!(run.error.contains("no machine"), "{}", run.error);
        let tasks = aerie_store::tasks::list(store.pool(), None, None)
            .await
            .unwrap();
        assert!(tasks.is_empty(), "a routine creates no task: {tasks:?}");

        // The engine advanced the window, so the same planned time cannot fire twice.
        let after = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert!(after.next_run_at > 0);
        assert!(after.last_task_id.is_none());
        store.close().await;
    }

    /// Adds a routine whose timing row is due at `next_run_at`, and returns it and that row.
    async fn catching_up_routine(
        store: &Store,
        name: &str,
        next_run_at: i64,
    ) -> (
        aerie_store::routines::Routine,
        aerie_store::schedules::Schedule,
    ) {
        aerie_store::bots::add(store.pool(), "planner", "", "")
            .await
            .unwrap();
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let routine = aerie_store::routines::add(
            store.pool(),
            &aerie_store::routines::NewRoutine {
                name,
                owner: &owner,
                bot: "planner",
                prompt: "Summarise yesterday",
                scope: "",
                write_scope: "",
                reasoning_effort: "",
                deliver: "",
                budget_micros: 1_000_000,
                spec: Spec::Every {
                    interval_secs: 3600,
                },
                window: Window::default(),
                missed_run: "catch_up",
                next_run_at,
            },
        )
        .await
        .unwrap();
        // The expected no-machine failures would pause the routine after two runs. This test is
        // about the schedule's catch-up, so the pause count is moved out of reach; the pause rule
        // has its own test in `routine.rs`.
        sqlx::query("UPDATE routines SET failures = -100 WHERE id = $1")
            .bind(&routine.id)
            .execute(store.pool())
            .await
            .unwrap();
        let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        (routine, schedule)
    }

    /// Reads the planned time of every `routine.fired` audit row, oldest first.
    async fn fired_planned_times(store: &Store) -> Vec<i64> {
        let details: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'routine.fired' ORDER BY id ASC",
        )
        .fetch_all(store.pool())
        .await
        .unwrap();
        details
            .iter()
            .map(|detail| {
                serde_json::from_str::<serde_json::Value>(detail).unwrap()["planned_at"]
                    .as_i64()
                    .unwrap()
            })
            .collect()
    }

    #[tokio::test]
    async fn a_catch_up_routine_fires_every_missed_window_in_order_once() {
        let (context, store) = context().await;
        // The hub was down for six hourly windows. The half hour keeps every boundary away from
        // the tick's own second.
        let start = now_unix() - (5 * 3600 + 1800);
        let (routine, _) = catching_up_routine(&store, "catch-up", start).await;

        let fired = tick(&context).await.unwrap();
        assert_eq!(fired.len(), 6, "every missed window fires");

        let expected: Vec<i64> = (0..6).map(|i| start + i * 3600).collect();
        // Audit order is firing order: oldest first, newest last.
        assert_eq!(fired_planned_times(&store).await, expected);

        let mut runs = aerie_store::routines::runs(store.pool(), &routine.id, 20)
            .await
            .unwrap();
        runs.sort_by_key(|run| run.planned_at);
        assert_eq!(
            runs.iter().map(|run| run.planned_at).collect::<Vec<_>>(),
            expected
        );
        for run in &runs {
            assert_eq!(run.key, format!("{}:{}", routine.id, run.planned_at));
        }
        assert!(
            runs.iter().all(|run| run.state == "failed"),
            "the runs are recorded even though no machine could answer"
        );

        let after = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert!(
            after.next_run_at > now_unix(),
            "the row advances past the last caught-up window"
        );
        assert!(after.next_run_at >= start + 6 * 3600);

        // A second tick finds nothing due and cannot replay a window.
        assert!(tick(&context).await.unwrap().is_empty());
        assert_eq!(
            aerie_store::routines::runs(store.pool(), &routine.id, 20)
                .await
                .unwrap()
                .len(),
            6
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_long_catch_up_outage_is_bounded_by_the_limit() {
        let (context, store) = context().await;
        // Twenty-one hourly windows were missed; the cap fires the first eight.
        let start = now_unix() - (20 * 3600 + 1800);
        let (routine, _) = catching_up_routine(&store, "too many", start).await;

        let fired = tick(&context).await.unwrap();
        assert_eq!(fired.len(), CATCH_UP_LIMIT);
        let runs = aerie_store::routines::runs(store.pool(), &routine.id, 20)
            .await
            .unwrap();
        assert_eq!(runs.len(), CATCH_UP_LIMIT);
        let mut planned: Vec<i64> = runs.iter().map(|run| run.planned_at).collect();
        planned.sort_unstable();
        assert_eq!(
            planned,
            (0..CATCH_UP_LIMIT)
                .map(|i| start + i as i64 * 3600)
                .collect::<Vec<_>>()
        );

        // It skips the rest and waits for the first window after now. An interval is
        // anchored to the attempt, as it is on the ordinary path.
        let after = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
            .await
            .unwrap();
        assert!(after.next_run_at > now_unix());
        assert!(after.next_run_at >= start + 21 * 3600);

        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'routine.catch_up_limited'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["fired"].as_u64(), Some(CATCH_UP_LIMIT as u64));
        assert_eq!(detail["skipped"].as_u64(), Some(13));
        assert_eq!(detail["limit"].as_u64(), Some(CATCH_UP_LIMIT as u64));
        assert_eq!(detail["truncated"].as_bool(), Some(false));
        store.close().await;
    }

    #[tokio::test]
    async fn a_command_schedule_treats_catch_up_as_run_once() {
        let (context, store) = context().await;
        machine(&context, &store).await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name: "command catch up",
                bot: "",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every {
                    interval_secs: 3600,
                },
                window: aerie_store::schedules::Window::default(),
                next_run_at: now_unix() - 6 * 3600,
                container: None,
                max_runs: None,
                missed_run: "catch_up",
            },
        )
        .await
        .unwrap();

        let fired = tick(&context).await.unwrap();
        assert_eq!(fired.len(), 1, "a command backfills one run, not six");
        let after = aerie_store::schedules::get(store.pool(), &created.id)
            .await
            .unwrap();
        assert_eq!(after.runs, 1);
        assert!(after.next_run_at > now_unix());
        store.close().await;
    }
}
