//! A tool call that waits for the owner.
//!
//! The API surface never runs a destructive tool call on its own. When the
//! proposal needs an approval it becomes a request here: the client is told the
//! identifier, the owner approves the exact command on the command line, and a
//! poll of the request reports whether a grant exists for it. The client then calls
//! the tool again, which is the loop an OpenAI tool call already has.
//!
//! The row holds the argument vector because the owner has to see what they are
//! approving. What it never holds is a token, a key, or a file's contents.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

/// How long a request waits for its owner.
pub const WAIT_SECS: i64 = 15 * 60;

/// One request for an approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiApproval {
    /// The identifier the client polls.
    pub id: String,
    /// The machine that would run the command.
    pub machine_id: String,
    /// The hash of the argument vector.
    pub action_hash: String,
    /// The argument vector, as JSON, for the owner to read.
    pub argv: Vec<String>,
    /// When the request was made.
    pub created_at: i64,
    /// When it stops being worth waiting for.
    pub expires_at: i64,
}

/// Creates one request and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the vector or the machine is empty, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn create(pool: &AnyPool, machine_id: &str, argv: &[String]) -> Result<String> {
    if machine_id.trim().is_empty() {
        return Err(AerieError::Invalid(
            "an approval request names a machine".to_owned(),
        ));
    }
    if argv.is_empty() {
        return Err(AerieError::Invalid(
            "an approval request names a command".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = aerie_core::now_unix();
    let action_hash = aerie_policy::grant::action_hash(argv);
    let argv_json = serde_json::to_string(argv)
        .map_err(|e| AerieError::Internal(format!("encode the command: {e}")))?;
    sqlx::query(
        "INSERT INTO api_approvals (id, machine_id, action_hash, argv_json, created_at, \
         expires_at, notified_at) VALUES ($1, $2, $3, $4, $5, $6, NULL)",
    )
    .bind(&id)
    .bind(machine_id)
    .bind(&action_hash)
    .bind(&argv_json)
    .bind(now)
    .bind(now.saturating_add(WAIT_SECS))
    .execute(pool)
    .await?;
    crate::append_audit(
        pool,
        None,
        Some(machine_id),
        "api.approval_requested",
        &serde_json::json!({
            "request_id": id,
            "action_hash": action_hash,
            "argv_len": argv.len(),
        }),
    )
    .await?;
    Ok(id)
}

/// Returns one request.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Internal`] when the stored vector does not parse.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<ApiApproval>> {
    use sqlx::Row as _;
    let row = sqlx::query(
        "SELECT id, machine_id, action_hash, argv_json, created_at, expires_at \
         FROM api_approvals WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let argv_json: String = row.try_get("argv_json")?;
    let argv: Vec<String> = serde_json::from_str(&argv_json)
        .map_err(|e| AerieError::Internal(format!("decode the command: {e}")))?;
    Ok(Some(ApiApproval {
        id: row.try_get("id")?,
        machine_id: row.try_get("machine_id")?,
        action_hash: row.try_get("action_hash")?,
        argv,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
    }))
}

/// Returns the requests that are still waiting for a person, oldest first.
///
/// This is the read the window draws and the watcher notifies on: a model asked for
/// permission to run a command on a machine, and the answer is a person's. A request
/// past its time is not waiting, so it is not listed — the client's poll is what finds
/// out it expired, and a window is not a queue of things that already failed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and [`AerieError::Internal`]
/// when a stored vector does not parse.
pub async fn pending(pool: &AnyPool) -> Result<Vec<ApiApproval>> {
    use sqlx::Row as _;
    let rows = sqlx::query(
        "SELECT id, machine_id, action_hash, argv_json, created_at, expires_at \
         FROM api_approvals WHERE expires_at > $1 ORDER BY created_at ASC, id ASC",
    )
    .bind(aerie_core::now_unix())
    .fetch_all(pool)
    .await?;
    let mut waiting = Vec::with_capacity(rows.len());
    for row in rows {
        let argv_json: String = row.try_get("argv_json")?;
        let argv: Vec<String> = serde_json::from_str(&argv_json)
            .map_err(|e| AerieError::Internal(format!("decode the command: {e}")))?;
        waiting.push(ApiApproval {
            id: row.try_get("id")?,
            machine_id: row.try_get("machine_id")?,
            action_hash: row.try_get("action_hash")?,
            argv,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
        });
    }
    Ok(waiting)
}

/// Records that a client was told the request is still waiting.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn note_poll(pool: &AnyPool, id: &str) -> Result<()> {
    sqlx::query("UPDATE api_approvals SET notified_at = $1 WHERE id = $2 AND notified_at IS NULL")
        .bind(aerie_core::now_unix())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes requests that are past their wait and returns how many went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn prune_expired(pool: &AnyPool) -> Result<u64> {
    let result = sqlx::query("DELETE FROM api_approvals WHERE expires_at <= $1")
        .bind(aerie_core::now_unix())
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> AnyPool {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        crate::test_support::insert_machine(store.pool(), "m-1").await;
        store.pool().clone()
    }

    #[tokio::test]
    async fn a_request_round_trips() {
        let pool = pool().await;
        let argv = vec!["rm".to_owned(), "-rf".to_owned(), "/opt/x".to_owned()];
        let id = create(&pool, "m-1", &argv).await.unwrap();
        let found = get(&pool, &id).await.unwrap().unwrap();
        assert_eq!(found.argv, argv);
        assert_eq!(found.machine_id, "m-1");
        assert_eq!(found.action_hash, aerie_policy::grant::action_hash(&argv));
        assert!(found.expires_at > found.created_at);
    }

    #[tokio::test]
    async fn a_request_names_a_machine_and_a_command() {
        let pool = pool().await;
        assert!(create(&pool, "m-1", &[]).await.is_err());
        assert!(create(&pool, "", &["ls".to_owned()]).await.is_err());
    }

    #[tokio::test]
    async fn an_expired_request_goes() {
        let pool = pool().await;
        let id = create(&pool, "m-1", &["ls".to_owned()]).await.unwrap();
        sqlx::query("UPDATE api_approvals SET expires_at = 1 WHERE id = $1")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(prune_expired(&pool).await.unwrap(), 1);
        assert!(get(&pool, &id).await.unwrap().is_none());
    }
}
