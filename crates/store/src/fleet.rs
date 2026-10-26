//! The fleet hold, and the emergency stop behind it.
//!
//! A hold is one row. While it is set, the listener dispatches no new job, and
//! the command line refuses to queue one. Cancelling is separate: an emergency
//! stop sets the hold first and then asks every running job to stop, so a job
//! that finishes between the two cannot be replaced by a new one.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// The key of the hold row.
const KEY: &str = "fleet_hold";

/// The hold, when one is set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hold {
    /// Why the operator stopped the fleet.
    pub reason: String,
    /// When the hold was set.
    pub since: i64,
}

/// Returns true when a value means "held".
fn is_set(value: &str) -> bool {
    !value.trim().is_empty()
}

/// Returns the hold, when the fleet is held.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn hold(pool: &SqlitePool) -> Result<Option<Hold>> {
    let row = sqlx::query("SELECT value, updated_at FROM settings WHERE key = ?")
        .bind(KEY)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let value: String = row.try_get("value")?;
    if !is_set(&value) {
        return Ok(None);
    }
    Ok(Some(Hold {
        reason: value,
        since: row.try_get("updated_at")?,
    }))
}

/// Sets the hold, replacing an earlier reason.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the reason is empty, so a hold always
/// says why, and [`AerieError::Storage`] when the write fails.
pub async fn set_hold(pool: &SqlitePool, reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid(
            "a hold needs a reason, so the next person knows why the fleet stopped".to_owned(),
        ));
    }
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
        .bind(KEY)
        .bind(reason)
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

/// Clears the hold.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn clear_hold(pool: &SqlitePool) -> Result<bool> {
    let result =
        sqlx::query("UPDATE settings SET value = '', updated_at = ? WHERE key = ? AND value <> ''")
            .bind(now_unix())
            .bind(KEY)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() == 1)
}

/// Asks every running job to stop, and returns how many were asked.
///
/// The caller sets the hold first. A job that starts between the two calls
/// would otherwise be missed, and an emergency stop that misses a job is not
/// an emergency stop.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn cancel_running(pool: &SqlitePool) -> Result<u64> {
    let result = sqlx::query(
        "UPDATE jobs SET cancel_requested = 1 WHERE status = 'running' AND cancel_requested = 0",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let store = crate::pool::Store::open_memory().await.unwrap();
        store.pool().clone()
    }

    #[tokio::test]
    async fn a_fresh_fleet_is_not_held() {
        let pool = pool().await;
        assert!(hold(&pool).await.unwrap().is_none());
        assert!(!clear_hold(&pool).await.unwrap());
    }

    #[tokio::test]
    async fn a_hold_says_why_and_survives_a_rewrite() {
        let pool = pool().await;
        set_hold(&pool, "suspicious activity").await.unwrap();
        let held = hold(&pool).await.unwrap().unwrap();
        assert_eq!(held.reason, "suspicious activity");
        assert!(held.since > 0);

        set_hold(&pool, "second reason").await.unwrap();
        assert_eq!(hold(&pool).await.unwrap().unwrap().reason, "second reason");
    }

    #[tokio::test]
    async fn a_hold_without_a_reason_is_refused() {
        let pool = pool().await;
        assert!(set_hold(&pool, "   ").await.is_err());
    }

    #[tokio::test]
    async fn clearing_makes_the_fleet_ready_again() {
        let pool = pool().await;
        set_hold(&pool, "stop").await.unwrap();
        assert!(clear_hold(&pool).await.unwrap());
        assert!(hold(&pool).await.unwrap().is_none());
    }

    async fn machine(pool: &SqlitePool, id: &str) {
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES (?, 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn job(pool: &SqlitePool, machine: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(
            pool,
            &crate::jobs::NewJob {
                machine_id: machine,
                conversation_id: None,
                argv: &["true".to_owned()],
                cwd: "/tmp",
                env_json: "{}",
                risk_class: "R0",
                network_policy: "none",
                requested_by: None,
            },
            &id,
        )
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn an_emergency_stop_cancels_only_a_running_job() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        let queued = job(&pool, "m1").await;
        let running = job(&pool, "m1").await;
        crate::jobs::mark_running(&pool, &running).await.unwrap();
        assert_eq!(cancel_running(&pool).await.unwrap(), 1);
        assert_eq!(
            crate::jobs::pending_cancels(&pool, "m1")
                .await
                .unwrap()
                .len(),
            1
        );
        let (status, _) = crate::jobs::job_status(&pool, &queued).await.unwrap();
        assert_eq!(status, "queued");
    }
}
