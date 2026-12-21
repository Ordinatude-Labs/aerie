//! The single owner and the one default workspace.
//!
//! Version 1 has exactly one user and one default workspace. The database
//! refuses a second row, and this module refuses a second call with a clear
//! error. The workspace identifier is the seam for Version 2.

use aerie_core::{AerieError, Result, UserId, WorkspaceId, now_unix};
use sqlx::AnyPool;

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
    pool: &AnyPool,
    username: &str,
    password: &str,
    workspace_name: &str,
) -> Result<Bootstrap> {
    if username.trim().is_empty() {
        return Err(AerieError::Invalid("empty username".to_owned()));
    }
    let password = password.to_owned();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password))
        .await
        .map_err(|e| AerieError::Internal(format!("password task: {e}")))??;
    create_owner(pool, username, &hash, workspace_name).await
}

/// Creates the owner and the default workspace once, with no password.
///
/// The desktop first run uses this path: the installation's key is in the platform key store, so
/// there is no password to hash. The stored value is [`auth::PASSWORDLESS_HASH`], which
/// [`auth::verify_password`] refuses for every password, including the empty string. CLI paths that
/// create an account with a password still use [`bootstrap_owner`].
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when an owner already exists, and [`AerieError::Storage`] when
/// the insert fails.
pub async fn bootstrap_owner_without_password(
    pool: &AnyPool,
    username: &str,
    workspace_name: &str,
) -> Result<Bootstrap> {
    create_owner(pool, username, auth::PASSWORDLESS_HASH, workspace_name).await
}

/// Writes the owner, workspace, and setup state with the hash the caller chose.
async fn create_owner(
    pool: &AnyPool,
    username: &str,
    hash: &str,
    workspace_name: &str,
) -> Result<Bootstrap> {
    let username = username.trim();
    if username.is_empty() {
        return Err(AerieError::Invalid("empty username".to_owned()));
    }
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

/// Returns the first enabled owner and the default workspace.
///
/// This is the acting owner for the paths that are not yet attributed to a
/// person — criteria signing, for one. An installation may now hold several
/// accounts, and any number of owners, so the answer is the oldest enabled owner
/// rather than "the only row".
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when setup has not run or no enabled owner is
/// left, which the store refuses to reach but a hand-edited database can.
pub async fn current_owner(pool: &AnyPool) -> Result<Bootstrap> {
    let owner: Option<String> = sqlx::query_scalar(
        "SELECT id FROM users WHERE role = 'owner' AND disabled = 0 \
         ORDER BY created_at ASC, id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    let Some(owner) = owner else {
        return Err(AerieError::NotFound("an enabled owner account".to_owned()));
    };
    let user_id = UserId::parse(&owner)?;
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
    async fn a_second_account_is_allowed_and_the_role_is_a_set() {
        // Version 1 refused a second row with a trigger. Team accounts replaced
        // that, so the check that matters is that the widening happened and the
        // forbidden value is still forbidden.
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('x', 'jesse', 'x', 'member', 0, 0)",
        )
        .execute(store.pool())
        .await
        .expect("a second account is allowed");
        let bad = sqlx::query(
            "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
             VALUES ('y', 'mallory', 'x', 'root', 0, 0)",
        )
        .execute(store.pool())
        .await;
        assert!(bad.is_err(), "a role outside the set is still refused");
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

    #[tokio::test]
    async fn a_passwordless_owner_cannot_authenticate_with_a_password() {
        let store = Store::open_memory().await.unwrap();
        bootstrap_owner_without_password(store.pool(), "owner", "Home")
            .await
            .unwrap();
        let current = current_owner(store.pool()).await.unwrap();
        assert!(!current.user_id.to_string().is_empty());
        let stored: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
            .bind(current.user_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(stored, auth::PASSWORDLESS_HASH);
        assert!(!auth::verify_password(&stored, ""));
        assert!(!auth::verify_password(&stored, "a long password 1"));
        store.close().await;
    }
}
