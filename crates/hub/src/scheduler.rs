//! The interval scheduler.
//!
//! One tick reads the schedules that are due, creates a task for each, and
//! dispatches it through [`crate::tasks::dispatch`] — the same gate the command
//! line uses. A schedule therefore cannot approve anything, cannot reach a held
//! or quarantined machine, and cannot run an R2 or R3 action that has no
//! per-action approval. A refusal is recorded and the schedule waits for its next
//! window.
//!
//! The tick runs inside the serving process, next to the listener. Two hubs on
//! the same store would both tick, so the store's single-row lease is a later
//! change; the deployment is one hub per store, and the row is advanced before
//! the task is dispatched, so a second tick cannot see the same window.

use std::sync::Arc;

use aerie_core::now_unix;
use aerie_store::schedules::Spec;

use crate::transport::HubContext;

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

/// Returns the next `count` run times, formatted in the schedule's own zone.
///
/// An interval schedule prints in UTC, because it has no zone.
///
/// # Errors
///
/// Returns the error from [`next_run`], and [`aerie_core::AerieError::Invalid`]
/// when the count is zero.
pub fn preview(spec: &Spec, after: i64, count: usize) -> aerie_core::Result<Vec<String>> {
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
        let next = next_run(spec, cursor)?;
        times.push(crate::cron::format(next, zone));
        cursor = next;
    }
    Ok(times)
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
        // One run at a time, which is the default overlap policy: a schedule
        // that fires every second must not pile up tasks behind a job that takes
        // a minute.
        if let Some(previous) = schedule.last_task_id.as_deref() {
            let state = aerie_store::tasks::get(pool, previous).await?.state;
            if !matches!(state.as_str(), "done" | "failed" | "cancelled") {
                let skipped_to = next_run(&schedule.spec, now)?;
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
                continue;
            }
        }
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
        let next_due = match next_run(&schedule.spec, now) {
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
                continue;
            }
        };
        aerie_store::schedules::advance(pool, &schedule.id, now, next_due, Some(&task_id)).await?;

        match crate::tasks::dispatch(context, &task_id).await {
            Ok(job_id) => {
                tracing::info!(
                    schedule = %schedule.name,
                    task_id,
                    job_id,
                    "a schedule fired"
                );
                created.push(task_id);
            }
            Err(error) => {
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
                aerie_store::tasks::refuse(pool, &task_id, &result).await?;
                aerie_store::append_audit(
                    pool,
                    Some(&owner),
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
            }
        }
    }
    Ok(created)
}

/// Runs [`tick`] on a fixed period until the task is dropped.
///
/// A tick that fails is logged and the next one still runs: a storage error on
/// one window must not stop the scheduler for the life of the process.
pub async fn run(context: Arc<HubContext>, period: std::time::Duration) {
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let started = std::time::Instant::now();
        if let Err(error) = tick(&context).await {
            tracing::error!(error = %error, "the scheduler tick failed");
        }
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

    async fn context() -> (Arc<HubContext>, Store) {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
            .await
            .unwrap();
        let context = Arc::new(HubContext {
            store: store.clone(),
            registry: crate::session::SessionRegistry::new(),
            approval_public_key: "00".repeat(32),
            heartbeat_interval_secs: 5,
            spill_root: std::path::PathBuf::new(),
            allowed_subnets: Vec::new(),
        });
        (context, store)
    }

    async fn schedule(store: &Store, name: &str) -> aerie_store::schedules::Schedule {
        let argv = vec!["date".to_owned()];
        let created = aerie_store::schedules::create(
            store.pool(),
            &aerie_store::schedules::NewSchedule {
                name,
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                spec: aerie_store::schedules::Spec::Every { interval_secs: 60 },
                next_run_at: 0,
                container: None,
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

    #[tokio::test]
    async fn a_due_schedule_creates_a_task_and_moves_its_window() {
        let (context, store) = context().await;
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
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

    #[tokio::test]
    async fn a_second_tick_in_the_same_window_does_nothing() {
        let (context, store) = context().await;
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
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
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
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
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        schedule(&store, "paused").await;
        aerie_store::schedules::set_state(store.pool(), "paused", "paused", 0)
            .await
            .unwrap();
        assert!(tick(&context).await.unwrap().is_empty());
        store.close().await;
    }
}
