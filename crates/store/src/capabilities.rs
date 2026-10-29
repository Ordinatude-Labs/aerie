//! Extra capabilities for one machine.
//!
//! Every machine starts from the policy baseline. An operator may grant one
//! more capability to one machine, deliberately and on the record. A grant is
//! stored in the `settings` table as a JSON array of capability names under
//! `machine_caps:<machine_id>`.

use aerie_core::{AerieError, Result, now_unix};
use aerie_policy::Capability;
use sqlx::{Row, SqliteConnection, SqlitePool};

/// The prefix of a machine capability key.
const PREFIX: &str = "machine_caps:";

/// Returns the settings key for one machine.
fn key(machine_id: &str) -> String {
    format!("{PREFIX}{machine_id}")
}

/// Trims and checks a machine identifier.
fn checked_machine(machine_id: &str) -> Result<&str> {
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return Err(AerieError::Invalid(
            "a machine capability needs a machine identifier".to_owned(),
        ));
    }
    Ok(machine_id)
}

/// Parses a stored value.
fn parse(value: &str) -> Result<Vec<String>> {
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(value)
        .map_err(|e| AerieError::Invalid(format!("machine capabilities are not a JSON array: {e}")))
}

/// Reads the stored names for one machine.
async fn read(conn: &mut SqliteConnection, machine_id: &str) -> Result<Vec<String>> {
    let row = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key(machine_id))
        .fetch_optional(&mut *conn)
        .await?;
    match row {
        Some(row) => parse(&row.try_get::<String, _>("value")?),
        None => Ok(Vec::new()),
    }
}

/// Writes the names for one machine.
async fn write(conn: &mut SqliteConnection, machine_id: &str, names: &[String]) -> Result<()> {
    let value = serde_json::to_string(names)
        .map_err(|e| AerieError::Invalid(format!("machine capabilities: {e}")))?;
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key(machine_id))
    .bind(value)
    .bind(now_unix())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Grants one capability to one machine.
///
/// The capability name must be one that [`Capability`] knows. A grant that is
/// already stored is accepted and changes nothing.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier or the capability
/// name is invalid, and [`AerieError::Storage`] when the read or the write
/// fails.
pub async fn grant(pool: &SqlitePool, machine_id: &str, capability: &str) -> Result<()> {
    let machine_id = checked_machine(machine_id)?;
    let capability = Capability::from_name(capability.trim())?;
    let mut tx = pool.begin().await?;
    let mut names = read(&mut tx, machine_id).await?;
    if !names.iter().any(|name| name == capability.as_str()) {
        names.push(capability.as_str().to_owned());
    }
    write(&mut tx, machine_id, &names).await?;
    tx.commit().await?;
    Ok(())
}

/// Lists the extra capabilities of one machine.
///
/// The list is empty when nothing is stored.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier is invalid or the
/// stored value is not a JSON array of names, and [`AerieError::Storage`] when
/// the read fails.
pub async fn list(pool: &SqlitePool, machine_id: &str) -> Result<Vec<String>> {
    let machine_id = checked_machine(machine_id)?;
    let mut conn = pool.acquire().await?;
    read(&mut conn, machine_id).await
}

/// Revokes one capability from one machine.
///
/// Returns true when the capability was stored and is now removed, and false
/// when it was not stored.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the machine identifier or the capability
/// name is invalid, and [`AerieError::Storage`] when the read or the write
/// fails.
pub async fn revoke(pool: &SqlitePool, machine_id: &str, capability: &str) -> Result<bool> {
    let machine_id = checked_machine(machine_id)?;
    let capability = Capability::from_name(capability.trim())?;
    let mut tx = pool.begin().await?;
    let mut names = read(&mut tx, machine_id).await?;
    let before = names.len();
    names.retain(|name| name != capability.as_str());
    if names.len() == before {
        return Ok(false);
    }
    write(&mut tx, machine_id, &names).await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> SqlitePool {
        Store::open_memory().await.unwrap().pool().clone()
    }

    #[tokio::test]
    async fn a_grant_is_listed() {
        let pool = pool().await;
        let id = "6f9619ff-8b86-d011-b42d-00cf4fc964ff";
        grant(&pool, id, "proc.pty").await.unwrap();
        assert_eq!(list(&pool, id).await.unwrap(), vec!["proc.pty".to_owned()]);
    }

    #[tokio::test]
    async fn an_unknown_name_is_refused() {
        let pool = pool().await;
        let id = "6f9619ff-8b86-d011-b42d-00cf4fc964ff";
        assert!(grant(&pool, id, "root.everything").await.is_err());
        assert_eq!(list(&pool, id).await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_revoke_reports_whether_it_removed_anything() {
        let pool = pool().await;
        let id = "6f9619ff-8b86-d011-b42d-00cf4fc964ff";
        grant(&pool, id, "proc.pty").await.unwrap();
        assert!(revoke(&pool, id, "proc.pty").await.unwrap());
        assert!(!revoke(&pool, id, "proc.pty").await.unwrap());
        assert!(list(&pool, id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_grant_is_per_machine() {
        let pool = pool().await;
        grant(&pool, "a", "proc.pty").await.unwrap();
        assert!(list(&pool, "b").await.unwrap().is_empty());
    }
}
