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
}
