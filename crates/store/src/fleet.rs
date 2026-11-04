//! The fleet hold, and the emergency stop behind it.
//!
//! A hold is one row. While it is set, the listener dispatches no new job, and
//! the command line refuses to queue one. Cancelling is separate: an emergency
//! stop sets the hold first and then asks every running job to stop, so a job
//! that finishes between the two cannot be replaced by a new one.
//!
//! A hold is either global or scoped to one machine. The global hold stops every
//! machine. A machine hold stops only that machine, and a global hold still
//! stops it as well.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The key of the global hold row.
const KEY: &str = "fleet_hold";

/// The prefix of a machine hold key.
const MACHINE_PREFIX: &str = "fleet_hold:";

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
pub async fn hold(pool: &AnyPool) -> Result<Option<Hold>> {
    let row = sqlx::query("SELECT value, updated_at FROM settings WHERE key = $1")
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
pub async fn set_hold(pool: &AnyPool, reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid(
            "a hold needs a reason, so the next person knows why the fleet stopped".to_owned(),
        ));
    }
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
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
pub async fn clear_hold(pool: &AnyPool) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE settings SET value = '', updated_at = $1 WHERE key = $2 AND value <> ''",
    )
    .bind(now_unix())
    .bind(KEY)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Returns the settings key for one machine hold.
fn machine_key(machine_id: &str) -> String {
    format!("{MACHINE_PREFIX}{machine_id}")
}

/// Returns the hold of one machine, when it is held.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is empty, and
/// [`AerieError::Storage`] when the query fails.
pub async fn machine_hold(pool: &AnyPool, machine_id: &str) -> Result<Option<Hold>> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine hold needs a machine identifier".to_owned(),
        ));
    }
    let row = sqlx::query("SELECT value, updated_at FROM settings WHERE key = $1")
        .bind(machine_key(machine_id))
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

/// Returns every machine hold that is set, with the machine identifier.
///
/// The interface shows the fleet as one table, and a hold is a property of a
/// machine in it. Reading them one at a time would make the table's cost grow
/// with the fleet, so this is one query.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn machine_holds(pool: &AnyPool) -> Result<Vec<(String, Hold)>> {
    // The settings table is small, and `LIKE 'fleet_hold:%'` would treat the
    // underscore in the prefix as a wildcard. The prefix is stripped in Rust
    // instead, which is exact on both dialects.
    let rows = sqlx::query("SELECT key, value, updated_at FROM settings")
        .fetch_all(pool)
        .await?;
    let mut holds = Vec::with_capacity(rows.len());
    for row in rows {
        let key: String = row.try_get("key")?;
        let value: String = row.try_get("value")?;
        if !is_set(&value) {
            continue;
        }
        let Some(machine_id) = key.strip_prefix(MACHINE_PREFIX) else {
            continue;
        };
        holds.push((
            machine_id.to_owned(),
            Hold {
                reason: value,
                since: row.try_get("updated_at")?,
            },
        ));
    }
    holds.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(holds)
}

/// Sets the hold of one machine, replacing an earlier reason.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier or the reason is
/// empty, so a hold always says why, and [`AerieError::Storage`] when the write
/// fails.
pub async fn hold_machine(pool: &AnyPool, machine_id: &str, reason: &str) -> Result<()> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine hold needs a machine identifier".to_owned(),
        ));
    }
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid(
            "a hold needs a reason, so the next person knows why the machine stopped".to_owned(),
        ));
    }
    sqlx::query("INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at")
        .bind(machine_key(machine_id))
        .bind(reason)
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

/// Clears the hold of one machine.
///
/// Returns true when a hold was set, and false when it was not.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is empty, and
/// [`AerieError::Storage`] when the write fails.
pub async fn clear_machine_hold(pool: &AnyPool, machine_id: &str) -> Result<bool> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine hold needs a machine identifier".to_owned(),
        ));
    }
    let result = sqlx::query(
        "UPDATE settings SET value = '', updated_at = $1 WHERE key = $2 AND value <> ''",
    )
    .bind(now_unix())
    .bind(machine_key(machine_id))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Asks every running job of one machine to stop, and returns how many were
/// asked.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is empty, and
/// [`AerieError::Storage`] when the write fails.
pub async fn cancel_running_machine(pool: &AnyPool, machine_id: &str) -> Result<u64> {
    cancel_running_machine_with_reason(pool, machine_id, crate::jobs::CancelReason::Fleet).await
}

/// Asks every running job of one machine to stop for a reason, and returns how
/// many were asked.
///
/// The reason reaches the agent, and the agent chooses the stop path from it: an
/// unknown-failure stop freezes the group before the kill, and the other reasons
/// kill directly.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is empty, and
/// [`AerieError::Storage`] when the write fails.
pub async fn cancel_running_machine_with_reason(
    pool: &AnyPool,
    machine_id: &str,
    reason: crate::jobs::CancelReason,
) -> Result<u64> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine hold needs a machine identifier".to_owned(),
        ));
    }
    let result = sqlx::query(
        "UPDATE jobs SET cancel_requested = 1, cancel_reason = $1 \
         WHERE machine_id = $2 AND status = 'running' AND cancel_requested = 0",
    )
    .bind(reason.as_str())
    .bind(machine_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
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
pub async fn cancel_running(pool: &AnyPool) -> Result<u64> {
    let result = sqlx::query(
        "UPDATE jobs SET cancel_requested = 1, cancel_reason = 'fleet' \
         WHERE status = 'running' AND cancel_requested = 0",
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> AnyPool {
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

    async fn machine(pool: &AnyPool, id: &str) {
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ($1, 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn job(pool: &AnyPool, machine: &str) -> String {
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
                container: None,
                secrets_json: "[]",
            },
            &id,
        )
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn a_machine_hold_says_why_and_clears_on_its_own() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        assert!(machine_hold(&pool, "m1").await.unwrap().is_none());
        assert!(!clear_machine_hold(&pool, "m1").await.unwrap());

        hold_machine(&pool, "m1", "disk full").await.unwrap();
        let held = machine_hold(&pool, "m1").await.unwrap().unwrap();
        assert_eq!(held.reason, "disk full");
        assert!(held.since > 0);

        hold_machine(&pool, "m1", "second reason").await.unwrap();
        assert_eq!(
            machine_hold(&pool, "m1").await.unwrap().unwrap().reason,
            "second reason"
        );

        assert!(clear_machine_hold(&pool, "m1").await.unwrap());
        assert!(machine_hold(&pool, "m1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_machine_hold_does_not_hold_another_machine_or_the_fleet() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        machine(&pool, "m2").await;
        hold_machine(&pool, "m1", "drill").await.unwrap();
        assert!(machine_hold(&pool, "m2").await.unwrap().is_none());
        assert!(hold(&pool).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn every_machine_hold_is_listed_and_a_cleared_one_is_not() {
        // The security view reads the holds in one call. A cleared hold must not
        // appear there as an empty reason, which would read as held.
        let pool = pool().await;
        machine(&pool, "m1").await;
        machine(&pool, "m2").await;
        hold_machine(&pool, "m1", "disk full").await.unwrap();
        hold_machine(&pool, "m2", "drill").await.unwrap();
        clear_machine_hold(&pool, "m2").await.unwrap();
        set_hold(&pool, "a fleet stop").await.unwrap();
        assert!(hold(&pool).await.unwrap().is_some());

        let holds = machine_holds(&pool).await.unwrap();
        assert_eq!(holds.len(), 1);
        assert_eq!(holds[0].0, "m1");
        assert_eq!(holds[0].1.reason, "disk full");
    }

    #[tokio::test]
    async fn a_machine_hold_without_a_reason_is_refused() {
        let pool = pool().await;
        assert!(hold_machine(&pool, "m1", "  ").await.is_err());
        assert!(hold_machine(&pool, "", "drill").await.is_err());
        assert!(machine_hold(&pool, "").await.is_err());
    }

    #[tokio::test]
    async fn a_machine_stop_cancels_only_that_machines_running_job() {
        let pool = pool().await;
        machine(&pool, "m1").await;
        machine(&pool, "m2").await;
        let mine = job(&pool, "m1").await;
        let theirs = job(&pool, "m2").await;
        crate::jobs::mark_running(&pool, &mine).await.unwrap();
        crate::jobs::mark_running(&pool, &theirs).await.unwrap();

        assert_eq!(cancel_running_machine(&pool, "m1").await.unwrap(), 1);
        assert_eq!(
            crate::jobs::pending_cancel_reasons(&pool, "m1")
                .await
                .unwrap(),
            vec![(mine, crate::jobs::CancelReason::Fleet)]
        );
        assert_eq!(
            crate::jobs::pending_cancels(&pool, "m1")
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            crate::jobs::pending_cancels(&pool, "m2")
                .await
                .unwrap()
                .is_empty()
        );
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
            crate::jobs::pending_cancel_reasons(&pool, "m1")
                .await
                .unwrap(),
            vec![(running, crate::jobs::CancelReason::Fleet)]
        );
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
