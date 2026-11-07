//! Notifications that a rule delivered to the window.
//!
//! The `desktop` notification channel is a row (ADR 0034). A hub has no channel to a window, and
//! the window reaches its hub over loopback, so the delivery is this table and the window's read is
//! [`recent`]. The payload is the fixed shape every transport carries — event, severity, summary,
//! time, link — and the schema has no column for anything else.

use aerie_core::Result;
use serde::Serialize;
use sqlx::{AnyPool, Row};

/// How long a notification waits for a window before it is dropped.
///
/// A window that was closed for a week should not open onto a week of rows. The prune happens on
/// the write, so the read stays a read: the window's route is declared read-only (ADR 0032), and a
/// route that deletes rows would make that sentence false.
pub const RETENTION_SECS: i64 = 24 * 60 * 60;

/// One notification waiting for the window.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DesktopNotification {
    /// The identifier the window dedupes by.
    pub id: String,
    /// The event name, for example `job.failed`.
    pub event: String,
    /// How urgent it is, as the transport names it.
    pub severity: String,
    /// One line for a person.
    pub summary: String,
    /// When the payload was made, in Unix seconds.
    pub ts: i64,
    /// A URL a reader can open, when there is one.
    pub link: Option<String>,
    /// The rule that sent it, when a rule did.
    pub rule: Option<String>,
    /// When the hub stored it.
    pub created_at: i64,
}

/// One notification to store.
#[derive(Clone, Debug)]
pub struct New<'a> {
    /// The event name.
    pub event: &'a str,
    /// The severity.
    pub severity: &'a str,
    /// One line for a person.
    pub summary: &'a str,
    /// The payload's own time.
    pub ts: i64,
    /// A link, when there is one.
    pub link: Option<&'a str>,
    /// The rule that sent it, when a rule did.
    pub rule: Option<&'a str>,
}

/// Stores one notification and returns its identifier.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the insert fails.
pub async fn push(pool: &AnyPool, note: &New<'_>) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO desktop_notifications \
         (id, event, severity, summary, ts, link, rule, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(&id)
    .bind(note.event)
    .bind(note.severity)
    .bind(note.summary)
    .bind(note.ts)
    .bind(note.link)
    .bind(note.rule)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    // Prune here, in the write, and not in the read: a window's route answers and does not delete
    // (ADR 0032). A notification that nobody read is still dropped, so the table cannot grow without
    // a bound while a hub with no window receives rule after rule.
    let _ = prune(pool, aerie_core::now_unix() - RETENTION_SECS).await?;
    Ok(id)
}

/// Returns the notifications stored since `since`, oldest first.
///
/// The window asks from the last one it announced, so this is a forward read and not a list of
/// everything: a window that starts asks from zero and gets the rows that survive the prune.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn recent(pool: &AnyPool, since: i64, limit: i64) -> Result<Vec<DesktopNotification>> {
    let rows = sqlx::query(
        "SELECT id, event, severity, summary, ts, link, rule, created_at \
         FROM desktop_notifications WHERE created_at > $1 ORDER BY created_at ASC, id ASC \
         LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(DesktopNotification {
                id: row.try_get("id")?,
                event: row.try_get("event")?,
                severity: row.try_get("severity")?,
                summary: row.try_get("summary")?,
                ts: row.try_get("ts")?,
                link: row.try_get("link")?,
                rule: row.try_get("rule")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Deletes notifications older than `before` and returns how many went.
///
/// The prune is by age, so nothing depends on a reader having seen a row. It runs from [`push`],
/// which is a write.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the delete fails.
pub async fn prune(pool: &AnyPool, before: i64) -> Result<u64> {
    let result = sqlx::query("DELETE FROM desktop_notifications WHERE created_at <= $1")
        .bind(before)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    fn note(event: &str) -> New<'_> {
        New {
            event,
            severity: "warning",
            summary: "a job failed on m-1",
            ts: 1_700_000_000,
            link: Some("https://hub.example/jobs/1"),
            rule: Some("ops"),
        }
    }

    #[tokio::test]
    async fn a_stored_notification_reads_back_with_the_fixed_payload_only() {
        let store = Store::open_memory().await.unwrap();
        let id = push(store.pool(), &note("job.failed")).await.unwrap();
        let rows = recent(store.pool(), 0, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].event, "job.failed");
        assert_eq!(rows[0].severity, "warning");
        assert_eq!(rows[0].rule.as_deref(), Some("ops"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_read_is_forward_from_a_time_and_old_rows_are_pruned() {
        let store = Store::open_memory().await.unwrap();
        let first = push(store.pool(), &note("job.failed")).await.unwrap();
        // `created_at` is the hub's clock, so a read from "now" must not see it and a read from
        // zero must.
        let now = aerie_core::now_unix();
        assert!(recent(store.pool(), now, 10).await.unwrap().is_empty());
        assert_eq!(recent(store.pool(), 0, 10).await.unwrap()[0].id, first);

        assert_eq!(prune(store.pool(), now).await.unwrap(), 1);
        assert!(recent(store.pool(), 0, 10).await.unwrap().is_empty());
        store.close().await;
    }
}
