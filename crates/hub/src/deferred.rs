//! Runs light, non-urgent work when a cheap model is available.
//!
//! A deferred task never writes and never carries an R2 or R3 action: it produces text a person
//! reads. The queue itself is [`aerie_store::deferred`]; this module is the runner beside the
//! serving hub's scheduler. It claims one task at a time and decides whether the moment is worth it:
//!
//! - A **free, local, or actively discounted** route runs the task now.
//! - A `by_time` task that is **due** runs even on a paid route, because the deadline is the reason
//!   it was queued.
//! - A paid route also runs when the provider is **idle**: no model call is in flight anywhere in
//!   this process, so the call does not compete with a person's work.
//! - Otherwise the task is released back to the queue and the next tick looks again. Nothing is
//!   failed because the moment was not cheap; the queue is where it waits.
//!
//! Backpressure is a queue depth ([`aerie_store::deferred::MAX_DEPTH`]) and an hourly spend cap,
//! both checked before a claim. A task whose estimate exceeds its own ceiling is failed with a
//! sentence rather than run and charged.

use std::path::PathBuf;
use std::time::Duration;

use aerie_core::{Result, now_unix};
use aerie_llm::Message;
use sqlx::AnyPool;

use crate::broker::{Activity, Broker, InstanceKey, Pace};

/// How often the runner looks for work.
pub const PERIOD: Duration = Duration::from_secs(60);

/// What the queue may spend in one hour, in millionths of a dollar.
pub const MAX_MICROS_PER_HOUR: i64 = 5_000_000;

/// Runs the deferred queue beside the serving hub.
///
/// A failure is logged and the loop keeps going: one bad task must not stop the queue, and the
/// next tick is the retry that costs nothing.
pub async fn run(pool: AnyPool, data_dir: PathBuf) {
    loop {
        sweep(&pool, &data_dir).await;
        match run_once(&pool, &data_dir).await {
            Ok(Some(task)) => {
                tracing::info!(task = %task.id, state = %task.state, "deferred task settled");
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "the deferred queue could not run"),
        }
        tokio::time::sleep(PERIOD).await;
    }
}

/// Runs the minute hygiene beside the deferred queue: expired memory and mailbox rows, bounded
/// workspace history, and bounded run-event retention.
async fn sweep(pool: &AnyPool, data_dir: &std::path::Path) {
    let now = now_unix();
    // Memory hygiene: an entry whose expiry passed is marked forgotten, which is a write every read
    // already behaves as if it had happened.
    let _ = aerie_store::memory::expire(pool, now).await;
    // Mailbox hygiene too: a message past its ttl is pruned, and §7.26's retention keeps ordinary
    // traffic 90 days and an escalated decision a year.
    let _ = aerie_store::mailbox::expire(pool, now).await;
    let _ = aerie_store::mailbox::retain(pool, now).await;
    // A workspace version is a record of a write; the newest hundred per file are the history a
    // person reads, and older ones are the disk filling with what nobody opens.
    let _ = aerie_store::squad_workspace::reconcile_disk(pool, data_dir).await;
    let _ = aerie_store::squad_workspace::retain(pool).await;
    // Run events are the replay copy of a turn. Old finished runs go first, the oldest remaining
    // runs are capped, and an active or recently finished run is kept for the window's replay.
    let _ = aerie_store::run_events::retain(pool, now).await;
}

/// Claims and runs one task, or returns `None` when there is nothing worth running now.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the queue or a route cannot be read. A task that cannot be
/// routed or answered is marked `failed` and returned, so the runner keeps going.
pub async fn run_once(
    pool: &AnyPool,
    data_dir: &std::path::Path,
) -> Result<Option<aerie_store::deferred::Task>> {
    let activity = Activity::shared();
    run_once_with_activity(pool, data_dir, &activity).await
}

/// As [`run_once`], reading idle from `activity`.
///
/// The serving hub's broker and the background runner's broker are separate objects, so the caller
/// passes the process-wide [`Activity`] they share. A test passes its own counter so "idle" and
/// "busy" are decided by the test rather than by whatever else is running in the test process.
async fn run_once_with_activity(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    activity: &Activity,
) -> Result<Option<aerie_store::deferred::Task>> {
    let now = now_unix();
    if aerie_store::deferred::spend_since(pool, now.saturating_sub(3_600)).await?
        >= MAX_MICROS_PER_HOUR
    {
        return Ok(None);
    }
    let Some(task) = aerie_store::deferred::claim(pool, now).await? else {
        return Ok(None);
    };
    run_task(pool, data_dir, task, false, activity).await
}

/// Claims one promoted task and runs it now, or returns `None` when it is not waiting.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the queue or a route cannot be read. A failure is stored on
/// the task, as it is for a background run.
pub async fn run_promoted(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    id: &str,
) -> Result<Option<aerie_store::deferred::Task>> {
    let Some(task) = aerie_store::deferred::claim_one(pool, id, now_unix()).await? else {
        return Ok(None);
    };
    let activity = Activity::shared();
    run_task(pool, data_dir, task, true, &activity).await
}

/// Whether the configured paid-work window is open at `now`.
///
/// The window is minutes of the day in its own IANA zone, so a window written in `Europe/London`
/// keeps its local hours across a daylight-saving change. A hand-edited zone that does not parse
/// closes the window rather than guessing.
fn window_open(window: &aerie_store::settings::DeferredWindow, now: i64) -> bool {
    let Ok(zone) = window.zone() else {
        return false;
    };
    let Some(local) =
        chrono::DateTime::from_timestamp(now, 0).map(|stamp| stamp.with_timezone(&zone))
    else {
        return false;
    };
    use chrono::Timelike as _;
    let minutes = i64::from(local.hour()) * 60 + i64::from(local.minute());
    window.contains(minutes)
}

/// Whether this route is one the task may run on now.
///
/// A free, local, or discounted route is always worth it; a paid one when the task is due, a person
/// promoted it, no provider call is in flight, or the configured quiet window is open. The price
/// read is the store's, so a discount that has expired is not one.
async fn worth_running(
    pool: &AnyPool,
    routed: &crate::route::Routed,
    task: &aerie_store::deferred::Task,
    now: i64,
    forced: bool,
    activity: &Activity,
) -> Result<bool> {
    let price =
        aerie_store::prices::price_of(pool, &routed.provider.id, &routed.choice.model).await?;
    let local = aerie_store::routing::is_loopback(&routed.provider.base_url);
    let discounted = price.as_ref().is_some_and(|price| {
        price.free || (price.discount_percent > 0 && !price.discount_expired(now))
    });
    let due = forced || task.by_time.is_some_and(|by| by <= now);
    let in_window = match aerie_store::settings::deferred_window(pool).await? {
        Some(window) => window_open(&window, now),
        None => false,
    };
    Ok(local || discounted || due || in_window || activity.is_idle())
}

/// Whether the cheapest route's estimate exceeds the task's own ceiling.
fn over_ceiling(routed: &crate::route::Routed, task: &aerie_store::deferred::Task) -> bool {
    task.cost_ceiling_micros > 0
        && routed
            .choice
            .estimate_micros
            .is_some_and(|estimate| estimate > task.cost_ceiling_micros)
}

/// Runs one claimed task, forced when a person promoted it.
///
/// A promoted task ignores the cheap-route condition: the person asked for the answer now, and the
/// queue's whole design is that a paid call waits for a reason. The ceiling still applies, so a
/// promotion cannot spend more than the task was allowed.
async fn run_task(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    task: aerie_store::deferred::Task,
    forced: bool,
    activity: &Activity,
) -> Result<Option<aerie_store::deferred::Task>> {
    let now = now_unix();
    let owner = match aerie_store::bootstrap::current_owner(pool).await {
        Ok(owner) => owner,
        Err(error) => {
            aerie_store::deferred::release(pool, &task.id).await?;
            return Err(error);
        }
    };
    let owner_id = owner.user_id.to_string();
    let day = crate::cli::utc_day(now);
    let limits = aerie_store::routing::limits_for(&task.prompt);
    let messages = [
        Message::System {
            content: "This is a short background task. Reply with the result only, without \
                      commentary about the task itself."
                .to_owned(),
        },
        Message::User {
            content: task.prompt.clone(),
        },
    ];
    // A key the provider refuses is the pool's question: quarantine it, leave it out, and route
    // again. Any other failure is the task's own and is stored with the provider's sentence.
    let mut skip: Vec<String> = Vec::new();
    let mut last_error: Option<aerie_core::AerieError> = None;
    let mut answered: Option<(
        String,
        aerie_store::providers::Provider,
        String,
        Option<String>,
        aerie_llm::TokenUsage,
    )> = None;
    for _ in 0..crate::route::MAX_KEY_ATTEMPTS {
        let routed = match crate::route::choose_pinned(
            pool,
            data_dir,
            &owner_id,
            aerie_store::grants::Purpose::CheapSubtask,
            &day,
            &limits,
            None,
            &skip,
        )
        .await
        {
            Ok(routed) => routed,
            Err(error) => {
                aerie_store::deferred::fail(pool, &task.id, error.message()).await?;
                return aerie_store::deferred::get(pool, &task.id).await.map(Some);
            }
        };
        // A task is worth running on a paid route only when its deadline says so or nobody is using
        // a provider right now.
        if !worth_running(pool, &routed, &task, now, forced, activity).await? {
            aerie_store::deferred::release(pool, &task.id).await?;
            return Ok(None);
        }
        if over_ceiling(&routed, &task) {
            aerie_store::deferred::fail(
                pool,
                &task.id,
                "the cheapest route's estimate exceeds the task's cost ceiling",
            )
            .await?;
            return aerie_store::deferred::get(pool, &task.id).await.map(Some);
        }
        let provider_name = routed.provider.name.clone();
        let model = routed.choice.model.clone();
        let key_id = routed.key_id.clone();
        let gate = routed
            .provider
            .owner_user_id
            .as_deref()
            .filter(|owner| *owner != owner_id)
            .map(|_| crate::provider::Gate {
                pool,
                user_id: &owner_id,
                provider_name: &provider_name,
                purpose: aerie_store::grants::Purpose::CheapSubtask,
                day: &day,
            });
        let broker = Broker::new();
        let provider = crate::provider::Context {
            broker: &broker,
            key: InstanceKey::new("deferred", "worker"),
            pace: Pace::default(),
            gate: gate.as_ref(),
            config: routed.config,
        };
        match crate::provider::call_with_usage(&provider, &messages).await {
            Ok((reply, usage)) => {
                answered = Some((reply, routed.provider, model, key_id, usage));
                break;
            }
            Err(error) => {
                if crate::route::key_refused(&error)
                    && let Some(key_id) = &key_id
                {
                    crate::route::retire_key(pool, key_id, error.message(), &mut skip).await;
                    last_error = Some(error);
                    continue;
                }
                aerie_store::deferred::fail(pool, &task.id, error.message()).await?;
                return aerie_store::deferred::get(pool, &task.id).await.map(Some);
            }
        }
    }
    let Some((reply, provider_row, model, key_id, usage)) = answered else {
        let reason = last_error.map_or_else(
            || "the provider keys were all refused".to_owned(),
            |error| error.message().to_owned(),
        );
        aerie_store::deferred::fail(pool, &task.id, &reason).await?;
        return aerie_store::deferred::get(pool, &task.id).await.map(Some);
    };
    let provider_name = provider_row.name.clone();
    let provider_id = provider_row.id.clone();
    let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
    let cost = aerie_store::prices::cost_micros(pool, &provider_id, &model, input, output)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    // What the pool key spent, so the cap the next selection reads counts this call too.
    if let Some(key_id) = &key_id
        && let Err(error) = aerie_store::provider_keys::record(
            pool,
            key_id,
            None,
            &aerie_store::provider_keys::Spend {
                provider_id: &provider_id,
                model: &model,
                day: &day,
                input_tokens: input,
                output_tokens: output,
                cost_micros: cost,
            },
        )
        .await
    {
        tracing::warn!(%error, "cannot record a provider key's usage");
    }
    aerie_store::deferred::finish(
        pool,
        &task.id,
        &aerie_store::deferred::Outcome {
            output: reply,
            provider: provider_name.clone(),
            model: model.clone(),
            tokens: input.saturating_add(output),
            cost_micros: cost,
        },
    )
    .await?;
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(&owner_id),
        None,
        "deferred.ran",
        &serde_json::json!({
            "task": task.id,
            "kind": task.kind,
            "provider": provider_name,
            "model": model,
            "tokens": input.saturating_add(output),
            "cost_micros": cost,
        }),
    )
    .await
    {
        tracing::warn!(%error, "cannot write the deferred audit row");
    }
    aerie_store::deferred::get(pool, &task.id).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// A hub store with an owner and a free loopback provider, so the cheap route exists.
    async fn fixture() -> (tempfile::TempDir, Store, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([55u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "laptop",
            aerie_store::providers::Kind::Ollama,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434/v1",
            "",
            &["small".to_owned()],
        )
        .await
        .unwrap();
        (dir, store, owner.user_id.to_string())
    }

    #[tokio::test]
    async fn an_empty_queue_does_nothing() {
        let (dir, store, _owner) = fixture().await;
        assert!(run_once(store.pool(), dir.path()).await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn the_minute_sweep_prunes_old_run_events_and_keeps_recent_ones() {
        let (dir, store, _owner) = fixture().await;
        let now = now_unix();
        let old = now - aerie_store::run_events::RETENTION_SECS - 10;
        let old_record = aerie_store::run_events::Record {
            event_id: 1,
            run_id: "old-run".to_owned(),
            kind: "run.finished".to_owned(),
            ts: old,
            actor: "bot-1".to_owned(),
            tool: String::new(),
            action: String::new(),
            decision: String::new(),
            risk: String::new(),
            state: "done".to_owned(),
            text: String::new(),
        };
        aerie_store::run_events::append(store.pool(), &old_record)
            .await
            .unwrap();
        let recent_start = aerie_store::run_events::Record {
            event_id: 1,
            run_id: "recent-run".to_owned(),
            kind: "run.started".to_owned(),
            ts: now - 5,
            actor: "bot-1".to_owned(),
            tool: String::new(),
            action: String::new(),
            decision: String::new(),
            risk: String::new(),
            state: "running".to_owned(),
            text: String::new(),
        };
        aerie_store::run_events::append(store.pool(), &recent_start)
            .await
            .unwrap();
        let recent_end = aerie_store::run_events::Record {
            event_id: 2,
            run_id: "recent-run".to_owned(),
            kind: "run.finished".to_owned(),
            ts: now - 4,
            actor: "bot-1".to_owned(),
            tool: String::new(),
            action: String::new(),
            decision: String::new(),
            risk: String::new(),
            state: "done".to_owned(),
            text: String::new(),
        };
        aerie_store::run_events::append(store.pool(), &recent_end)
            .await
            .unwrap();

        sweep(store.pool(), dir.path()).await;
        assert!(
            aerie_store::run_events::for_run(store.pool(), "old-run")
                .await
                .unwrap()
                .is_empty(),
            "the minute sweep did not prune an old run"
        );
        assert_eq!(
            aerie_store::run_events::for_run(store.pool(), "recent-run")
                .await
                .unwrap()
                .len(),
            2,
            "the minute sweep pruned a recent run needed for replay"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_task_runs_on_a_paid_route_when_the_provider_is_idle() {
        let (dir, store, _owner) = fixture().await;
        aerie_store::providers::set_enabled(store.pool(), None, "laptop", false)
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([55u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "cloud",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://api.example.test/v1",
            &sealer.seal("cloud-key").unwrap(),
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let cloud = aerie_store::providers::resolve(store.pool(), None, "cloud")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cloud.id,
            "big",
            aerie_store::prices::Price::per_million(1, 1),
        )
        .await
        .unwrap();
        let task = aerie_store::deferred::enqueue(
            store.pool(),
            &aerie_store::deferred::New {
                kind: "summary",
                prompt: "summarise this",
                deadline_class: "none",
                by_time: None,
                cost_ceiling_micros: 0,
            },
        )
        .await
        .unwrap();
        // Nothing is in flight, so the paid route is taken even though no deadline made it run.
        let settled = run_once_with_activity(store.pool(), dir.path(), &Activity::new())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.id, task.id);
        assert!(
            settled.state == "failed" || settled.state == "done",
            "an idle provider lets a paid task run: {}",
            settled.state
        );
        store.close().await;
    }

    #[test]
    fn the_configured_window_opens_in_its_own_zone_and_wraps_midnight() {
        let window =
            aerie_store::settings::DeferredWindow::parse("22:00-07:00", "Europe/London").unwrap();
        // 2026-12-17 23:30 UTC is 23:30 GMT in London, inside the overnight window.
        assert!(window_open(&window, 1_797_550_200));
        // 2026-12-17 12:00 UTC is noon in London, outside the window.
        assert!(!window_open(&window, 1_797_508_800));
        // 2026-07-01 22:30 UTC is 23:30 BST in London, still inside local hours.
        assert!(window_open(&window, 1_782_945_000));
        let broken = aerie_store::settings::DeferredWindow {
            start: 0,
            end: 60,
            timezone: "Not/AZone".to_owned(),
        };
        assert!(!window_open(&broken, 1_797_550_200));
    }

    #[tokio::test]
    async fn a_task_waits_when_the_only_route_is_paid_and_the_provider_is_busy() {
        let (dir, store, _owner) = fixture().await;
        aerie_store::providers::set_enabled(store.pool(), None, "laptop", false)
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([55u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "cloud",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://api.example.test/v1",
            &sealer.seal("cloud-key").unwrap(),
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let cloud = aerie_store::providers::resolve(store.pool(), None, "cloud")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cloud.id,
            "big",
            aerie_store::prices::Price::per_million(10_000_000, 10_000_000),
        )
        .await
        .unwrap();
        // Disable the free provider so the only route is the paid one.
        aerie_store::providers::set_enabled(store.pool(), None, "laptop", false)
            .await
            .unwrap();
        let task = aerie_store::deferred::enqueue(
            store.pool(),
            &aerie_store::deferred::New {
                kind: "summary",
                prompt: "summarise this",
                deadline_class: "none",
                by_time: None,
                cost_ceiling_micros: 0,
            },
        )
        .await
        .unwrap();
        // A person's call is in flight, so the paid route waits for a cheaper moment.
        let activity = Activity::new();
        activity.occupy_for_test();
        assert!(
            run_once_with_activity(store.pool(), dir.path(), &activity)
                .await
                .unwrap()
                .is_none()
        );
        let after = aerie_store::deferred::get(store.pool(), &task.id)
            .await
            .unwrap();
        assert_eq!(
            after.state, "queued",
            "a paid route is not used while the provider is busy"
        );
        // A configured window that covers this minute is the third paid-route trigger, even while a
        // call is in flight. The provider has no server, so the task is attempted and settles failed.
        let now = now_unix();
        let local_minutes = (now.rem_euclid(86_400) / 60) as i64;
        let window = aerie_store::settings::DeferredWindow {
            start: (local_minutes - 2).rem_euclid(1440),
            end: (local_minutes + 2).rem_euclid(1440),
            timezone: "UTC".to_owned(),
        };
        aerie_store::settings::set_deferred_window(store.pool(), Some(&window))
            .await
            .unwrap();
        let settled = run_once_with_activity(store.pool(), dir.path(), &activity)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.id, task.id);
        assert!(
            settled.state == "failed" || settled.state == "done",
            "an open window runs a paid task while the provider is busy: {}",
            settled.state
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_due_task_runs_on_a_paid_route() {
        let (dir, store, _owner) = fixture().await;
        aerie_store::providers::set_enabled(store.pool(), None, "laptop", false)
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([55u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "cloud",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://api.example.test/v1",
            &sealer.seal("cloud-key").unwrap(),
            &["big".to_owned()],
        )
        .await
        .unwrap();
        let cloud = aerie_store::providers::resolve(store.pool(), None, "cloud")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cloud.id,
            "big",
            aerie_store::prices::Price::per_million(1, 1),
        )
        .await
        .unwrap();
        let task = aerie_store::deferred::enqueue(
            store.pool(),
            &aerie_store::deferred::New {
                kind: "report",
                prompt: "write the note",
                deadline_class: "by_time",
                by_time: Some(now_unix().saturating_sub(1)),
                cost_ceiling_micros: 0,
            },
        )
        .await
        .unwrap();
        // The provider has no server on the far end, so the call fails; the point is that a due task
        // is claimed and settled rather than released.
        let settled = run_once(store.pool(), dir.path()).await.unwrap().unwrap();
        assert_eq!(settled.id, task.id);
        assert!(
            settled.state == "failed" || settled.state == "done",
            "a due task is attempted, not released: {}",
            settled.state
        );
        store.close().await;
    }
}
