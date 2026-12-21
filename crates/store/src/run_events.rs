//! Persisted run events for trace replay.
//!
//! The live trace in the hub is a bounded ring buffer. This table keeps a row for each event so a
//! finished run can be replayed after the ring has moved on or the hub has restarted. Replay reads
//! these rows only: it never runs a tool and never asks an approval again.
//!
//! A row carries the same fields as the live event and never a tool result or a secret. `text` is
//! the bounded, redacted delta of a `model.delta` event.

use aerie_core::Result;
use serde::Serialize;
use sqlx::{AnyPool, Row};

/// How long a finished run's events are kept, in seconds (30 days).
pub const RETENTION_SECS: i64 = 30 * 24 * 60 * 60;

/// The minimum age before a run can be pruned, in seconds (1 hour).
///
/// It protects the run that just finished, and any active run, from a sweep that happens to run
/// during replay.
pub const RECENT_GRACE_SECS: i64 = 60 * 60;

/// The most rows the table may hold after a pruning sweep.
pub const MAX_ROWS: i64 = 20_000;

/// One run summary for the window's run-history picker.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RunSummary {
    /// The run identifier.
    pub run_id: String,
    /// The bot or actor that caused the run.
    pub actor: String,
    /// Unix seconds of the first stored event.
    pub first_ts: i64,
    /// Unix seconds of the last stored event.
    pub last_ts: i64,
    /// The state word of the last stored event, such as `running`, `done`, or `failed`.
    pub state: String,
    /// How many events the run holds.
    pub event_count: i64,
}

/// One stored run event.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Record {
    /// The event's process-local id from the live feed.
    pub event_id: i64,
    /// The run the event belongs to.
    pub run_id: String,
    /// The event kind, such as `model.delta`.
    pub kind: String,
    /// Unix seconds.
    pub ts: i64,
    /// The bot or actor that caused it.
    pub actor: String,
    /// The tool name on a tool event, or empty.
    pub tool: String,
    /// The clipped action on a tool event, or empty.
    pub action: String,
    /// `allowed` or `refused` on a finished tool, or empty.
    pub decision: String,
    /// The risk class on a tool event, or empty.
    pub risk: String,
    /// The state word, such as `running`, `done`, or `cancelled`.
    pub state: String,
    /// The bounded delta text of a `model.delta` event, or empty.
    pub text: String,
}

/// Appends one run event row.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the insert fails.
pub async fn append(pool: &AnyPool, record: &Record) -> Result<()> {
    sqlx::query(
        "INSERT INTO run_events \
         (event_id, run_id, kind, ts, actor, tool, action, decision, risk, state, text) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(record.event_id)
    .bind(&record.run_id)
    .bind(&record.kind)
    .bind(record.ts)
    .bind(&record.actor)
    .bind(&record.tool)
    .bind(&record.action)
    .bind(&record.decision)
    .bind(&record.risk)
    .bind(&record.state)
    .bind(&record.text)
    .execute(pool)
    .await?;
    Ok(())
}

/// Reads one run's stored events, oldest first.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn for_run(pool: &AnyPool, run_id: &str) -> Result<Vec<Record>> {
    let rows = sqlx::query(
        "SELECT event_id, run_id, kind, ts, actor, tool, action, decision, risk, state, text \
         FROM run_events WHERE run_id = $1 ORDER BY id ASC",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(record_of).collect()
}

/// Returns recent runs in newest-first order, grouped by `run_id`.
///
/// The actor and state are read from the run's last stored event, so a finished run reports its
/// terminal word and an active run reports `running`. The list reads the durable rows only.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn recent_runs(pool: &AnyPool, limit: i64) -> Result<Vec<RunSummary>> {
    let rows = sqlx::query(
        "SELECT r.run_id, \
                COUNT(*) AS event_count, \
                MIN(r.ts) AS first_ts, \
                MAX(r.ts) AS last_ts, \
                (SELECT s.state FROM run_events s WHERE s.run_id = r.run_id \
                 ORDER BY s.id DESC LIMIT 1) AS state, \
                (SELECT a.actor FROM run_events a WHERE a.run_id = r.run_id \
                 ORDER BY a.id DESC LIMIT 1) AS actor \
         FROM run_events r \
         GROUP BY r.run_id \
         ORDER BY MAX(r.id) DESC \
         LIMIT $1",
    )
    .bind(limit.max(1))
    .fetch_all(pool)
    .await?;
    rows.iter().map(summary_of).collect()
}

/// Reads every stored run summary, oldest first, for pruning.
async fn all_runs_oldest_first(pool: &AnyPool) -> Result<Vec<RunSummary>> {
    let rows = sqlx::query(
        "SELECT r.run_id, \
                COUNT(*) AS event_count, \
                MIN(r.ts) AS first_ts, \
                MAX(r.ts) AS last_ts, \
                (SELECT s.state FROM run_events s WHERE s.run_id = r.run_id \
                 ORDER BY s.id DESC LIMIT 1) AS state, \
                (SELECT a.actor FROM run_events a WHERE a.run_id = r.run_id \
                 ORDER BY a.id DESC LIMIT 1) AS actor \
         FROM run_events r \
         GROUP BY r.run_id \
         ORDER BY MAX(r.id) ASC",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(summary_of).collect()
}

/// Deletes every event of one run and returns how many rows went.
async fn delete_run(pool: &AnyPool, run_id: &str) -> Result<u64> {
    let gone = sqlx::query("DELETE FROM run_events WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(gone)
}

/// Prunes old and excess stored run events and returns how many rows went.
///
/// A run is removed as a whole so a replay can never show a partial run. A run whose last event is
/// still `running`, and every run inside the recent grace window, is kept; a run old enough for
/// retention and not active is removed first, then the oldest remaining runs are removed until the
/// table is at or below [`MAX_ROWS`].
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query or a delete fails.
pub async fn retain(pool: &AnyPool, now: i64) -> Result<u64> {
    retain_limited(pool, now, RETENTION_SECS, RECENT_GRACE_SECS, MAX_ROWS).await
}

/// The pruning rule with explicit bounds, so a test can prove both the age and row cap without
/// writing twenty thousand rows.
async fn retain_limited(
    pool: &AnyPool,
    now: i64,
    retention_secs: i64,
    grace_secs: i64,
    max_rows: i64,
) -> Result<u64> {
    let runs = all_runs_oldest_first(pool).await?;
    let age_cutoff = now.saturating_sub(retention_secs);
    let grace_cutoff = now.saturating_sub(grace_secs);
    let mut deleted = 0_u64;
    let mut alive = Vec::with_capacity(runs.len());
    for run in runs {
        let old = run.last_ts <= age_cutoff && run.last_ts < grace_cutoff;
        if old && run.state != "running" {
            deleted = deleted.saturating_add(delete_run(pool, &run.run_id).await?);
        } else {
            alive.push(run);
        }
    }
    let max_rows = max_rows.max(0);
    let mut total: i64 = alive
        .iter()
        .map(|run| run.event_count.max(0))
        .fold(0_i64, i64::saturating_add);
    if total > max_rows {
        for run in &alive {
            if total <= max_rows {
                break;
            }
            let active = run.state == "running";
            let recent = run.last_ts >= grace_cutoff;
            if active || recent {
                continue;
            }
            let gone = delete_run(pool, &run.run_id).await?;
            deleted = deleted.saturating_add(gone);
            total = total.saturating_sub(run.event_count.max(0));
        }
    }
    Ok(deleted)
}

fn summary_of(row: &sqlx::any::AnyRow) -> Result<RunSummary> {
    Ok(RunSummary {
        run_id: row.try_get("run_id")?,
        actor: row.try_get("actor")?,
        first_ts: row.try_get("first_ts")?,
        last_ts: row.try_get("last_ts")?,
        state: row.try_get("state")?,
        event_count: row.try_get("event_count")?,
    })
}

fn record_of(row: &sqlx::any::AnyRow) -> Result<Record> {
    Ok(Record {
        event_id: row.try_get("event_id")?,
        run_id: row.try_get("run_id")?,
        kind: row.try_get("kind")?,
        ts: row.try_get("ts")?,
        actor: row.try_get("actor")?,
        tool: row.try_get("tool")?,
        action: row.try_get("action")?,
        decision: row.try_get("decision")?,
        risk: row.try_get("risk")?,
        state: row.try_get("state")?,
        text: row.try_get("text")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(run: &str, event_id: i64, kind: &str, text: &str) -> Record {
        Record {
            event_id,
            run_id: run.to_owned(),
            kind: kind.to_owned(),
            ts: 10 + event_id,
            actor: "bot-1".to_owned(),
            tool: String::new(),
            action: String::new(),
            decision: String::new(),
            risk: String::new(),
            state: "running".to_owned(),
            text: text.to_owned(),
        }
    }

    #[tokio::test]
    async fn events_are_stored_and_replayed_oldest_first_per_run() {
        let store = crate::Store::open_memory().await.unwrap();
        append(store.pool(), &record("run-a", 1, "run.started", ""))
            .await
            .unwrap();
        append(store.pool(), &record("run-a", 2, "model.delta", "Hel"))
            .await
            .unwrap();
        append(store.pool(), &record("run-b", 1, "run.started", ""))
            .await
            .unwrap();
        append(store.pool(), &record("run-a", 3, "model.delta", "lo"))
            .await
            .unwrap();

        let rows = for_run(store.pool(), "run-a").await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].kind, "run.started");
        assert_eq!(rows[1].text, "Hel");
        assert_eq!(rows[2].text, "lo");
        assert!(rows.iter().all(|row| row.run_id == "run-a"));
        assert!(
            for_run(store.pool(), "run-missing")
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    fn timed(run: &str, event_id: i64, kind: &str, ts: i64, actor: &str, state: &str) -> Record {
        Record {
            event_id,
            run_id: run.to_owned(),
            kind: kind.to_owned(),
            ts,
            actor: actor.to_owned(),
            tool: String::new(),
            action: String::new(),
            decision: String::new(),
            risk: String::new(),
            state: state.to_owned(),
            text: String::new(),
        }
    }

    #[tokio::test]
    async fn recent_runs_group_by_run_newest_first_with_actor_times_state_and_count() {
        let store = crate::Store::open_memory().await.unwrap();
        append(
            store.pool(),
            &timed("run-a", 1, "run.started", 100, "bot-a", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("run-a", 2, "run.finished", 105, "bot-a", "done"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("run-b", 1, "run.started", 200, "bot-b", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("run-b", 2, "model.asked", 201, "bot-b", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("run-b", 3, "run.failed", 205, "bot-b", "failed"),
        )
        .await
        .unwrap();

        let runs = recent_runs(store.pool(), 10).await.unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].run_id, "run-b");
        assert_eq!(runs[0].actor, "bot-b");
        assert_eq!(runs[0].first_ts, 200);
        assert_eq!(runs[0].last_ts, 205);
        assert_eq!(runs[0].state, "failed");
        assert_eq!(runs[0].event_count, 3);
        assert_eq!(runs[1].run_id, "run-a");
        assert_eq!(runs[1].state, "done");
        assert_eq!(runs[1].event_count, 2);

        let limited = recent_runs(store.pool(), 1).await.unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].run_id, "run-b");
        store.close().await;
    }

    #[tokio::test]
    async fn retain_drops_old_terminal_runs_and_keeps_active_and_recent_runs() {
        let store = crate::Store::open_memory().await.unwrap();
        let now = 2_000_000_i64;
        let old = now - RETENTION_SECS - 100;
        append(
            store.pool(),
            &timed("old-done", 1, "run.started", old, "bot-old", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("old-done", 2, "run.finished", old + 1, "bot-old", "done"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("old-active", 1, "run.started", old, "bot-live", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("recent", 1, "run.started", now - 30, "bot-new", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("recent", 2, "run.finished", now - 29, "bot-new", "done"),
        )
        .await
        .unwrap();

        let gone = retain(store.pool(), now).await.unwrap();
        assert_eq!(gone, 2, "only the old finished run's rows are pruned");
        assert!(
            for_run(store.pool(), "old-done").await.unwrap().is_empty(),
            "an old finished run stayed"
        );
        assert_eq!(
            for_run(store.pool(), "old-active").await.unwrap().len(),
            1,
            "an active run was pruned"
        );
        assert_eq!(
            for_run(store.pool(), "recent").await.unwrap().len(),
            2,
            "a recent run needed for replay was pruned"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn retain_enforces_a_row_cap_from_the_oldest_runs_while_protecting_recent_runs() {
        let store = crate::Store::open_memory().await.unwrap();
        let now = 2_000_000_i64;
        // Three old runs sit outside the grace window, two rows each.
        for (index, run) in ["run-old-1", "run-old-2", "run-old-3"].iter().enumerate() {
            let ts = now - 20_000 + i64::try_from(index).unwrap_or(0) * 1_000;
            append(
                store.pool(),
                &timed(run, 1, "run.started", ts, "bot", "running"),
            )
            .await
            .unwrap();
            append(
                store.pool(),
                &timed(run, 2, "run.finished", ts + 1, "bot", "done"),
            )
            .await
            .unwrap();
        }
        // A recent run is inside the grace window and must survive the cap.
        append(
            store.pool(),
            &timed("run-recent", 1, "run.started", now - 10, "bot", "running"),
        )
        .await
        .unwrap();
        append(
            store.pool(),
            &timed("run-recent", 2, "run.finished", now - 9, "bot", "done"),
        )
        .await
        .unwrap();

        // Eight rows exist. Keep at most four: the recent run (2) and the newest old run (2).
        let gone = retain_limited(store.pool(), now, RETENTION_SECS, RECENT_GRACE_SECS, 4)
            .await
            .unwrap();
        assert_eq!(gone, 4, "the oldest old runs should provide the cap");
        assert!(
            for_run(store.pool(), "run-old-1").await.unwrap().is_empty(),
            "the oldest run stayed"
        );
        assert!(for_run(store.pool(), "run-old-2").await.unwrap().is_empty());
        assert_eq!(
            for_run(store.pool(), "run-old-3").await.unwrap().len(),
            2,
            "the newest old run should survive within the cap"
        );
        assert_eq!(
            for_run(store.pool(), "run-recent").await.unwrap().len(),
            2,
            "the recent run was pruned by the cap"
        );
        store.close().await;
    }
}
