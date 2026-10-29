//! The single owner and the one default workspace.
//!
//! Version 1 has exactly one user and one default workspace. The database
//! refuses a second row, and this module refuses a second call with a clear
//! error. The workspace identifier is the seam for Version 2.

use aerie_core::{AerieError, Result, UserId, WorkspaceId, now_unix};
use sqlx::{Row, SqlitePool};

use crate::auth;

/// The identifiers of the owner and the default workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bootstrap {
    /// The owner account.
    pub user_id: UserId,
    /// The default workspace.
    pub workspace_id: WorkspaceId,
}

/// Creates the owner and the default workspace once.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when an owner already exists,
/// [`AerieError::Crypto`] when the password hash fails, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn bootstrap_owner(
    pool: &SqlitePool,
    username: &str,
    password: &str,
    workspace_name: &str,
) -> Result<Bootstrap> {
    let username = username.trim();
    if username.is_empty() {
        return Err(AerieError::Invalid("empty username".to_owned()));
    }
    let password = password.to_owned();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password))
        .await
        .map_err(|e| AerieError::Internal(format!("password task: {e}")))??;
    let workspace_name = workspace_name.trim().to_owned();
    let workspace_name = if workspace_name.is_empty() {
        "Default".to_owned()
    } else {
        workspace_name
    };

    let mut tx = pool.begin().await?;
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *tx)
        .await?;
    if existing > 0 {
        return Err(AerieError::Invalid(
            "this installation already has its owner".to_owned(),
        ));
    }

    let user_id = UserId::new();
    let workspace_id = WorkspaceId::new();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
         VALUES ($1, $2, $3, 'owner', 0, $4)",
    )
    .bind(user_id.to_string())
    .bind(username)
    .bind(hash)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO workspaces (id, name, is_default, created_at) VALUES ($1, $2, 1, $3)")
        .bind(workspace_id.to_string())
        .bind(workspace_name)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO setup_state (id, step, completed_at, completed_by) VALUES (1, 'owner', $1, $2)",
    )
    .bind(now)
    .bind(user_id.to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Bootstrap {
        user_id,
        workspace_id,
    })
}

/// Returns the owner and the default workspace.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when setup has not run, and
/// [`AerieError::Internal`] when more than one owner exists.
pub async fn current_owner(pool: &SqlitePool) -> Result<Bootstrap> {
    let users = sqlx::query("SELECT id FROM users ORDER BY created_at ASC")
        .fetch_all(pool)
        .await?;
    if users.is_empty() {
        return Err(AerieError::NotFound("the owner account".to_owned()));
    }
    if users.len() > 1 {
        return Err(AerieError::Internal(
            "more than one owner row exists".to_owned(),
        ));
    }
    let user_id = UserId::parse(&users[0].try_get::<String, _>("id")?)?;
    let workspace: String =
        sqlx::query_scalar("SELECT id FROM workspaces WHERE is_default = 1 LIMIT 1")
            .fetch_one(pool)
            .await?;
    Ok(Bootstrap {
        user_id,
        workspace_id: WorkspaceId::parse(&workspace)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    #[tokio::test]
    async fn creates_one_owner_and_one_workspace() {
        let store = Store::open_memory().await.unwrap();
        let created = bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let current = current_owner(store.pool()).await.unwrap();
        assert_eq!(created.user_id, current.user_id);
        assert_eq!(created.workspace_id, current.workspace_id);
        let workspaces: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(workspaces, 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_owner_is_refused() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        assert!(
            bootstrap_owner(store.pool(), "other", "a long password 2", "Home")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_database_refuses_a_second_user_row() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let result = sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('x', 'x', 'x', 'owner', 0, 0)",
        )
        .execute(store.pool())
        .await;
        assert!(result.is_err(), "the trigger must refuse a second owner");
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_default_workspace_is_refused() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let result = sqlx::query(
            "INSERT INTO workspaces (id, name, is_default, created_at) VALUES ('w2', 'Two', 1, 0)",
        )
        .execute(store.pool())
        .await;
        assert!(result.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn owner_is_required_before_a_read() {
        let store = Store::open_memory().await.unwrap();
        assert!(current_owner(store.pool()).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_short_password_is_refused() {
        let store = Store::open_memory().await.unwrap();
        assert!(
            bootstrap_owner(store.pool(), "owner", "short", "Home")
                .await
                .is_err()
        );
        store.close().await;
    }
}
