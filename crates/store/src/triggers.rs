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
    /// The version of the secret. A rotation increments it.
    pub secret_version: i64,
    /// How many events a rolling minute allows. Zero is no limit.
    pub per_minute: i64,
    /// The JSON keys the body must hold.
    pub require_keys: Vec<String>,
    /// The `path=value` a body must match, when one is set.
    pub filter: Option<String>,
    /// The machine event that fires this trigger, when it is a hub-driven one.
    pub on_event: Option<String>,
    /// The endpoint a connector trigger polls.
    pub poll_url: Option<String>,
    /// How often it polls, in seconds.
    pub poll_interval_secs: Option<i64>,
    /// The dotted key in the response that holds the new cursor.
    pub poll_cursor_path: Option<String>,
    /// The request header that carries the current cursor.
    pub poll_cursor_header: Option<String>,
    /// The last cursor the hub saw.
    pub poll_cursor: Option<String>,
    /// When the next poll is due.
    pub poll_next_at: Option<i64>,
    /// The header that carries the credential, when one is set. The sealed value is
    /// not part of this row: a reader of a trigger does not need it.
    pub poll_credential_header: Option<String>,
    /// True when a credential is stored. A reader can say so without opening it.
    pub has_credential: bool,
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
    /// The JSON keys the body must hold.
    pub require_keys: &'a [String],
    /// The `path=value` a body must match.
    pub filter: Option<&'a str>,
    /// The machine event that fires this trigger.
    pub on_event: Option<&'a str>,
}

/// Derives the secret that signs a request for one trigger.
///
/// The value is stable for one master key, one identifier, and one version, so the
/// operator prints it once and the hub recomputes it on every request. A rotation
/// increments the version, which retires the old secret without moving the URL.
#[must_use]
pub fn secret(master: &MasterKey, trigger_id: &str, version: i64) -> String {
    let info = format!("{trigger_id}:{version}");
    let key = expand_sha256_32(SALT, info.as_bytes(), master.expose());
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
         container_image, created_at, require_keys, filter, on_event) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&id)
    .bind(new.name)
    .bind(new.machine_id)
    .bind(&argv_json)
    .bind(new.cwd)
    .bind(i64::from(new.container.is_some()))
    .bind(new.container.unwrap_or(""))
    .bind(now_unix())
    .bind(if new.require_keys.is_empty() {
        None
    } else {
        Some(new.require_keys.join(","))
    })
    .bind(new.filter)
    .bind(new.on_event)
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
    let row = sqlx::query("SELECT * FROM triggers WHERE name = $1")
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
        require_keys: row
            .try_get::<Option<String>, _>("require_keys")?
            .map(|text| {
                text.split(',')
                    .filter(|part| !part.trim().is_empty())
                    .map(|part| part.trim().to_owned())
                    .collect()
            })
            .unwrap_or_default(),
        filter: row.try_get("filter")?,
        on_event: row.try_get("on_event")?,
        poll_url: row.try_get("poll_url")?,
        poll_interval_secs: row.try_get("poll_interval_secs")?,
        poll_cursor_path: row.try_get("poll_cursor_path")?,
        poll_cursor_header: row.try_get("poll_cursor_header")?,
        poll_cursor: row.try_get("poll_cursor")?,
        poll_next_at: row.try_get("poll_next_at")?,
        poll_credential_header: row.try_get("poll_credential_header")?,
        has_credential: row
            .try_get::<Option<String>, _>("poll_credential")?
            .is_some(),
        secret_version: row.try_get("secret_version")?,
        per_minute: row.try_get("per_minute")?,
    })
}

/// Retires the current secret and returns the trigger with a new version.
///
/// The old secret stops working at once: there is one live secret per trigger, so a
/// rotation is a revocation and a reissue in one step.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that name.
pub async fn rotate(pool: &SqlitePool, name: &str) -> Result<Trigger> {
    let result =
        sqlx::query("UPDATE triggers SET secret_version = secret_version + 1 WHERE name = $1")
            .bind(name)
            .execute(pool)
            .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Sets how many events a rolling minute allows. Zero turns the throttle off.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a negative limit, and
/// [`AerieError::NotFound`] when no trigger has that name.
pub async fn set_per_minute(pool: &SqlitePool, name: &str, per_minute: i64) -> Result<Trigger> {
    if per_minute < 0 {
        return Err(AerieError::Invalid(
            "a trigger allows a count of events, not a negative one".to_owned(),
        ));
    }
    let result = sqlx::query("UPDATE triggers SET per_minute = $1 WHERE name = $2")
        .bind(per_minute)
        .bind(name)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Returns how many events the trigger accepted in the last `window_secs`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn recent_events(
    pool: &SqlitePool,
    trigger_id: &str,
    now: i64,
    window_secs: i64,
) -> Result<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trigger_events WHERE trigger_id = $1 AND seen_at > $2",
    )
    .bind(trigger_id)
    .bind(now - window_secs)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Returns the enabled connector triggers that are due at `now`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn due_polls(pool: &SqlitePool, now: i64) -> Result<Vec<Trigger>> {
    let rows = sqlx::query(
        "SELECT * FROM triggers WHERE enabled = 1 AND poll_url IS NOT NULL \
         AND poll_next_at <= $1 ORDER BY poll_next_at, name",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_trigger).collect()
}

/// Records the cursor a poll produced and when the next poll is due.
///
/// The cursor is written even when it did not move, so a poll that found nothing still
/// counts as done and the next one waits its interval rather than hammering the
/// endpoint.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn record_poll(
    pool: &SqlitePool,
    id: &str,
    cursor: Option<&str>,
    next_at: i64,
) -> Result<()> {
    sqlx::query(
        "UPDATE triggers SET poll_cursor = COALESCE($1, poll_cursor), poll_next_at = $2 \
         WHERE id = $3",
    )
    .bind(cursor)
    .bind(next_at)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Stores a sealed credential for a connector.
///
/// The caller seals the value; this function never sees the plaintext. A credential is
/// only useful with the header that carries it, so both are written together.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty header or value, and
/// [`AerieError::NotFound`] when no trigger has that name.
pub async fn set_credential(
    pool: &SqlitePool,
    name: &str,
    header: &str,
    sealed: &str,
) -> Result<Trigger> {
    if header.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a credential needs the header that carries it".to_owned(),
        ));
    }
    if sealed.trim().is_empty() {
        return Err(AerieError::Invalid("the sealed value is empty".to_owned()));
    }
    let result = sqlx::query(
        "UPDATE triggers SET poll_credential = $1, poll_credential_header = $2 WHERE name = $3",
    )
    .bind(sealed)
    .bind(header)
    .bind(name)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Returns the sealed credential of one trigger, with the header that carries it.
///
/// The value is sealed; the caller opens it with the store's key.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that name.
pub async fn sealed_credential(pool: &SqlitePool, id: &str) -> Result<Option<(String, String)>> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT poll_credential, poll_credential_header FROM triggers WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((sealed, header)) = row else {
        return Err(AerieError::NotFound(format!("trigger {id}")));
    };
    Ok(match (sealed, header) {
        (Some(sealed), Some(header)) => Some((sealed, header)),
        _ => None,
    })
}

/// What a poll needs to know about a connector's credential.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The sealed value the poll sends.
    pub sealed: String,
    /// The header that carries it.
    pub header: String,
    /// When it expires, when the provider said.
    pub expires_at: Option<i64>,
    /// Where a new one comes from, when a refresh token is stored.
    pub refresh_url: Option<String>,
    /// The sealed refresh token.
    pub refresh_token: Option<String>,
}

/// Returns the credential state of one trigger.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no trigger has that identifier.
pub async fn credential_state(pool: &SqlitePool, id: &str) -> Result<Option<Credential>> {
    /// One credential row, in the order the query selects its columns.
    type Row = (
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT poll_credential, poll_credential_header, poll_credential_expires_at, \
             poll_refresh_url, poll_refresh_token FROM triggers WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((sealed, header, expires_at, refresh_url, refresh_token)) = row else {
        return Err(AerieError::NotFound(format!("trigger {id}")));
    };
    Ok(match (sealed, header) {
        (Some(sealed), Some(header)) => Some(Credential {
            sealed,
            header,
            expires_at,
            // A refresh needs both halves, so a URL with no token is not a refresh.
            refresh_url: refresh_url.filter(|_| refresh_token.is_some()),
            refresh_token,
        }),
        _ => None,
    })
}

/// Records where a credential is refreshed from and when it expires.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a refresh URL that is not `http(s)`, and
/// [`AerieError::NotFound`] when no trigger has that name.
pub async fn set_refresh(
    pool: &SqlitePool,
    name: &str,
    refresh_url: Option<&str>,
    sealed_refresh_token: Option<&str>,
    expires_at: Option<i64>,
) -> Result<Trigger> {
    if let Some(url) = refresh_url {
        let url = url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(AerieError::Invalid(format!(
                "the refresh URL {url} is not an http or https URL"
            )));
        }
        if url.contains([' ', '\n', '\r']) {
            return Err(AerieError::Invalid(
                "a refresh URL holds no space or newline".to_owned(),
            ));
        }
        if sealed_refresh_token.is_none_or(str::is_empty) {
            return Err(AerieError::Invalid(
                "a refresh URL needs a refresh token beside it".to_owned(),
            ));
        }
    }
    let result = sqlx::query(
        "UPDATE triggers SET poll_refresh_url = $1, poll_refresh_token = $2, \
         poll_credential_expires_at = $3 WHERE name = $4",
    )
    .bind(refresh_url)
    .bind(sealed_refresh_token)
    .bind(expires_at)
    .bind(name)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Writes the credential a refresh produced, and when it expires.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the write fails.
pub async fn renew_credential(
    pool: &SqlitePool,
    id: &str,
    sealed: &str,
    sealed_refresh_token: Option<&str>,
    expires_at: Option<i64>,
) -> Result<()> {
    sqlx::query(
        "UPDATE triggers SET poll_credential = $1, poll_credential_expires_at = $2, \
         poll_refresh_token = COALESCE($3, poll_refresh_token) WHERE id = $4",
    )
    .bind(sealed)
    .bind(expires_at)
    .bind(sealed_refresh_token)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Adds a connector poll to an existing trigger.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an interval that is not positive, and
/// [`AerieError::NotFound`] when no trigger has that name.
pub async fn set_poll(
    pool: &SqlitePool,
    name: &str,
    url: &str,
    interval_secs: i64,
    cursor_path: &str,
    cursor_header: &str,
    first_at: i64,
) -> Result<Trigger> {
    if interval_secs <= 0 {
        return Err(AerieError::Invalid(
            "a connector needs a positive poll interval".to_owned(),
        ));
    }
    if cursor_path.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a connector needs the key in the response that holds the cursor".to_owned(),
        ));
    }
    if cursor_header.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a connector needs the request header that carries the cursor".to_owned(),
        ));
    }
    let result = sqlx::query(
        "UPDATE triggers SET poll_url = $1, poll_interval_secs = $2, poll_cursor_path = $3, \
         poll_cursor_header = $4, poll_next_at = $5 WHERE name = $6",
    )
    .bind(url)
    .bind(interval_secs)
    .bind(cursor_path)
    .bind(cursor_header)
    .bind(first_at)
    .bind(name)
    .execute(pool)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("trigger {name}")));
    }
    get_by_name(pool, name).await
}

/// Returns the enabled triggers that fire on one machine event.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn for_event(pool: &SqlitePool, event: &str) -> Result<Vec<Trigger>> {
    let rows =
        sqlx::query("SELECT * FROM triggers WHERE on_event = $1 AND enabled = 1 ORDER BY name")
            .bind(event)
            .fetch_all(pool)
            .await?;
    rows.iter().map(row_to_trigger).collect()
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
    let result = sqlx::query("UPDATE triggers SET enabled = $1 WHERE name = $2")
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
    sqlx::query("DELETE FROM trigger_events WHERE trigger_id = $1")
        .bind(&trigger.id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM triggers WHERE id = $1")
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
    sqlx::query("DELETE FROM trigger_events WHERE seen_at < $1")
        .bind(now - window_secs)
        .execute(pool)
        .await?;
    let result = sqlx::query(
        "INSERT INTO trigger_events (trigger_id, event_id, seen_at) VALUES ($1, $2, $3) \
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
    sqlx::query("UPDATE triggers SET fired = fired + 1, last_fired_at = $1 WHERE id = $2")
        .bind(now)
        .bind(trigger_id)
        .execute(pool)
        .await?;
    Ok(())
}
