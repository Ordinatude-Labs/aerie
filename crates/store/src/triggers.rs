//! Inbound webhook triggers.
//!
//! A trigger is a stored command and the machine it runs on. The secret that signs
//! a request is **derived** from the master key and the trigger identifier, so the
//! database alone cannot sign anything: a copy without the master key is useless,
//! and there is no secret column to leak.
//!
//! A trigger can start work and nothing else. It cannot approve, change policy, or
//! name an action that the gate would refuse — the request goes through the same
//! admin channel as a job typed at the command line.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

use crate::kdf::expand_sha256_32;
use crate::secret_store::MasterKey;

/// The salt of the trigger-secret derivation. Changing it invalidates every
/// secret that was ever printed.
const SALT: &[u8] = b"aerie trigger secret";

/// One trigger.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trigger {
    /// The identifier.
    pub id: String,
    /// The name in the URL path.
    pub name: String,
    /// False when the trigger is switched off.
    pub enabled: bool,
    /// The machine, or `None` for the first active one.
    pub machine_id: Option<String>,
    /// The command.
    pub argv: Vec<String>,
    /// The working directory.
    pub cwd: String,
    /// The container request.
    pub container: Option<String>,
    /// How many requests it accepted.
    pub fired: i64,
    /// When it last fired.
    pub last_fired_at: Option<i64>,
}

/// The values needed to add a trigger.
pub struct NewTrigger<'a> {
    /// The name in the URL path.
    pub name: &'a str,
    /// The machine, or `None`.
    pub machine_id: Option<&'a str>,
    /// The command.
    pub argv: &'a [String],
    /// The working directory.
    pub cwd: &'a str,
    /// The container request.
    pub container: Option<&'a str>,
}

/// Derives the secret that signs a request for one trigger.
///
/// The value is stable for one master key and one identifier, so the operator
/// prints it once and the hub recomputes it on every request.
#[must_use]
pub fn secret(master: &MasterKey, trigger_id: &str) -> String {
    let key = expand_sha256_32(SALT, trigger_id.as_bytes(), master.expose());
    aerie_core::hash::hex_encode(&key)
}

/// Adds one trigger.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty name or command, and
/// [`AerieError::Storage`] when the name is taken.
pub async fn create(pool: &SqlitePool, new: &NewTrigger<'_>) -> Result<Trigger> {
    if new.name.trim().is_empty() {
        return Err(AerieError::Invalid("a trigger needs a name".to_owned()));
    }
    if !new
        .name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(format!(
            "the trigger name {} holds a character that a URL path cannot carry; use letters, \
             digits, - and _",
            new.name
        )));
    }
    if new.argv.is_empty() {
        return Err(AerieError::Invalid("a trigger needs a command".to_owned()));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let argv_json = serde_json::to_string(new.argv)
        .map_err(|e| AerieError::Storage(format!("trigger argv: {e}")))?;
    sqlx::query(
        "INSERT INTO triggers (id, name, machine_id, argv_json, cwd, container, \
         container_image, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(new.name)
    .bind(new.machine_id)
    .bind(&argv_json)
    .bind(new.cwd)
    .bind(i64::from(new.container.is_some()))
    .bind(new.container.unwrap_or(""))
    .bind(now_unix())
    .execute(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            AerieError::Invalid(format!("a trigger named {} already exists", new.name))
        }
        other => AerieError::Storage(format!("trigger: {other}")),
    })?;
    get_by_name(pool, new.name).await
}

/// Returns one trigger by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that name.
pub async fn get_by_name(pool: &SqlitePool, name: &str) -> Result<Trigger> {
    let row = sqlx::query("SELECT * FROM triggers WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("trigger {name}")))?;
    row_to_trigger(&row)
}

/// Reads a row into a trigger.
fn row_to_trigger(row: &sqlx::sqlite::SqliteRow) -> Result<Trigger> {
    let argv_json: String = row.try_get("argv_json")?;
    let argv: Vec<String> = serde_json::from_str(&argv_json)
        .map_err(|e| AerieError::Storage(format!("trigger argv: {e}")))?;
    let container: i64 = row.try_get("container")?;
    Ok(Trigger {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        enabled: row.try_get::<i64, _>("enabled")? == 1,
        machine_id: row.try_get("machine_id")?,
        argv,
        cwd: row.try_get("cwd")?,
        container: (container == 1)
            .then(|| row.try_get::<Option<String>, _>("container_image"))
            .transpose()?
            .map(|image| image.unwrap_or_default()),
        fired: row.try_get("fired")?,
        last_fired_at: row.try_get("last_fired_at")?,
    })
}

/// Returns every trigger, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Trigger>> {
    let rows = sqlx::query("SELECT * FROM triggers ORDER BY name")
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_trigger).collect()
}

/// Switches one trigger on or off.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that name.
pub async fn set_enabled(pool: &SqlitePool, name: &str, enabled: bool) -> Result<Trigger> {
    let result = sqlx::query("UPDATE triggers SET enabled = ? WHERE name = ?")
        .bind(i64::from(enabled))
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Removes one trigger and its replay history.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that name.
pub async fn remove(pool: &SqlitePool, name: &str) -> Result<()> {
    let trigger = get_by_name(pool, name).await?;
    sqlx::query("DELETE FROM trigger_events WHERE trigger_id = ?")
        .bind(&trigger.id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM triggers WHERE id = ?")
        .bind(&trigger.id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Records one accepted event, or reports that it was seen before.
///
/// Returns `false` for a replay. Events older than the window are pruned on every
/// call, so the table cannot grow without bound.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn accept_event(
    pool: &SqlitePool,
    trigger_id: &str,
    event_id: &str,
    now: i64,
    window_secs: i64,
) -> Result<bool> {
    sqlx::query("DELETE FROM trigger_events WHERE seen_at < ?")
        .bind(now - window_secs)
        .execute(pool)
        .await?;
    let result = sqlx::query(
        "INSERT INTO trigger_events (trigger_id, event_id, seen_at) VALUES (?, ?, ?) \
         ON CONFLICT (trigger_id, event_id) DO NOTHING",
    )
    .bind(trigger_id)
    .bind(event_id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Counts one firing.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn mark_fired(pool: &SqlitePool, trigger_id: &str, now: i64) -> Result<()> {
    sqlx::query("UPDATE triggers SET fired = fired + 1, last_fired_at = ? WHERE id = ?")
        .bind(now)
        .bind(trigger_id)
        .execute(pool)
        .await?;
    Ok(())
}
