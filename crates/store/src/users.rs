//! The people who can sign in.
//!
//! Version 1 had exactly one: a trigger refused a second row and the role
//! allowed one value. Both are gone, and this module is the way an account is
//! created and changed.
//!
//! The one rule that survives is that an installation always has somebody who can
//! administer it. `set_role` and `set_disabled` refuse the change that would leave
//! no enabled owner, and the check is here rather than in a trigger because it is
//! a rule about a set of rows: SQLite has no statement-level trigger, so a trigger
//! could only refuse the row that keeps the installation working.

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row};

use crate::auth::hash_password;

/// What an account may do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    /// Everything, including creating other accounts.
    Owner,
    /// Everything except account administration.
    Admin,
    /// Their own work.
    Member,
}

impl Role {
    /// Returns the stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }

    /// Reads a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Storage`] for a value the schema does not allow.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "owner" => Ok(Self::Owner),
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            other => Err(AerieError::Storage(format!(
                "the stored role {other:?} is not one this build knows"
            ))),
        }
    }
}

/// One account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct User {
    /// The identifier.
    pub id: String,
    /// The name a person types.
    pub username: String,
    /// What the account may do.
    pub role: Role,
    /// True when the account may not sign in.
    pub disabled: bool,
    /// When the account was created.
    pub created_at: i64,
}

fn from_row(row: &sqlx::any::AnyRow) -> Result<User> {
    Ok(User {
        id: row.try_get("id")?,
        username: row.try_get("username")?,
        role: Role::parse(&row.try_get::<String, _>("role")?)?,
        disabled: crate::pool::read_flag(row, "disabled")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Creates an account.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is empty, that holds a
/// character a name cannot carry, or that is taken, and for a password the
/// hasher refuses. Returns [`AerieError::Storage`] when the insert fails.
pub async fn create(pool: &AnyPool, username: &str, password: &str, role: Role) -> Result<User> {
    let username = username.trim();
    if username.is_empty() {
        return Err(AerieError::Invalid("an account needs a name".to_owned()));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(AerieError::Invalid(
            "a name holds letters, digits, a dot, a dash, or an underscore".to_owned(),
        ));
    }
    let hash = hash_password(password)?;
    let id = uuid::Uuid::new_v4().to_string();
    let result = sqlx::query(
        "INSERT INTO users (id, username, password_hash, role, disabled, created_at) \
         VALUES ($1, $2, $3, $4, 0, $5)",
    )
    .bind(&id)
    .bind(username)
    .bind(hash)
    .bind(role.as_str())
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await;
    match result {
        Ok(_) => {}
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(AerieError::Invalid(format!(
                "an account named {username} already exists"
            )));
        }
        Err(error) => return Err(error.into()),
    }
    get(pool, username)
        .await?
        .ok_or_else(|| AerieError::Storage("the account vanished after its insert".to_owned()))
}

/// Returns one account by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails or a stored role is one
/// this build does not know.
pub async fn get(pool: &AnyPool, username: &str) -> Result<Option<User>> {
    let row = sqlx::query(
        "SELECT id, username, role, disabled, created_at FROM users WHERE username = $1",
    )
    .bind(username)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// Returns one account by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails or a stored role is one
/// this build does not know.
pub async fn get_by_id(pool: &AnyPool, id: &str) -> Result<Option<User>> {
    let row =
        sqlx::query("SELECT id, username, role, disabled, created_at FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    row.as_ref().map(from_row).transpose()
}

/// Returns every account, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<User>> {
    let rows = sqlx::query(
        "SELECT id, username, role, disabled, created_at FROM users ORDER BY created_at, username",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(from_row).collect()
}

/// Returns the number of enabled owners.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn enabled_owners(pool: &AnyPool) -> Result<i64> {
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'owner' AND disabled = 0")
            .fetch_one(pool)
            .await?;
    Ok(count)
}

/// Changes what an account may do.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no account has that name, and
/// [`AerieError::Invalid`] when the change would leave the installation with no
/// enabled owner.
pub async fn set_role(pool: &AnyPool, username: &str, role: Role) -> Result<User> {
    let user = require(pool, username).await?;
    if user.role == Role::Owner && role != Role::Owner {
        refuse_the_last_owner(pool, &user).await?;
    }
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(&user.id)
        .bind(role.as_str())
        .execute(pool)
        .await?;
    require(pool, username).await
}

/// Disables or enables an account.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no account has that name, and
/// [`AerieError::Invalid`] when disabling would leave no enabled owner.
pub async fn set_disabled(pool: &AnyPool, username: &str, disabled: bool) -> Result<User> {
    let user = require(pool, username).await?;
    if disabled && user.role == Role::Owner && !user.disabled {
        refuse_the_last_owner(pool, &user).await?;
    }
    sqlx::query("UPDATE users SET disabled = $2 WHERE id = $1")
        .bind(&user.id)
        .bind(i64::from(disabled))
        .execute(pool)
        .await?;
    require(pool, username).await
}

async fn require(pool: &AnyPool, username: &str) -> Result<User> {
    get(pool, username)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("an account named {username}")))
}

/// Refuses a change that would take the last enabled owner away.
async fn refuse_the_last_owner(pool: &AnyPool, user: &User) -> Result<()> {
    if user.disabled {
        // It is already not an owner in the sense that matters.
        return Ok(());
    }
    if enabled_owners(pool).await? <= 1 {
        return Err(AerieError::Invalid(
            "this would leave the installation with no enabled owner".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_second_account_can_be_created() {
        let store = store().await;
        let user = create(
            store.pool(),
            "jesse",
            "another long password 1",
            Role::Member,
        )
        .await
        .unwrap();
        assert_eq!(user.role, Role::Member);
        assert!(!user.disabled);
        assert_eq!(list(store.pool()).await.unwrap().len(), 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_name_is_unique_and_a_bad_name_is_refused() {
        let store = store().await;
        create(
            store.pool(),
            "jesse",
            "another long password 1",
            Role::Member,
        )
        .await
        .unwrap();
        let duplicate = create(
            store.pool(),
            "jesse",
            "a third long password 1",
            Role::Member,
        )
        .await
        .unwrap_err();
        assert!(
            duplicate.to_string().contains("already exists"),
            "{duplicate}"
        );
        assert!(
            create(
                store.pool(),
                "with space",
                "a third long password 1",
                Role::Member
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_last_enabled_owner_cannot_be_demoted_or_disabled() {
        let store = store().await;
        create(
            store.pool(),
            "jesse",
            "another long password 1",
            Role::Admin,
        )
        .await
        .unwrap();
        let demote = set_role(store.pool(), "owner", Role::Member)
            .await
            .unwrap_err();
        assert!(demote.to_string().contains("no enabled owner"), "{demote}");
        let disable = set_disabled(store.pool(), "owner", true).await.unwrap_err();
        assert!(
            disable.to_string().contains("no enabled owner"),
            "{disable}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_owner_lets_the_first_step_down() {
        let store = store().await;
        create(
            store.pool(),
            "jesse",
            "another long password 1",
            Role::Owner,
        )
        .await
        .unwrap();
        let demoted = set_role(store.pool(), "owner", Role::Admin).await.unwrap();
        assert_eq!(demoted.role, Role::Admin);
        assert_eq!(enabled_owners(store.pool()).await.unwrap(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_owner_is_not_a_way_around_the_rule() {
        let store = store().await;
        // Two owners, one disabled: disabling the other is now the last enabled
        // owner going away, and it is refused.
        create(
            store.pool(),
            "jesse",
            "another long password 1",
            Role::Owner,
        )
        .await
        .unwrap();
        set_disabled(store.pool(), "jesse", true).await.unwrap();
        let refused = set_disabled(store.pool(), "owner", true).await.unwrap_err();
        assert!(
            refused.to_string().contains("no enabled owner"),
            "{refused}"
        );
        store.close().await;
    }
}
