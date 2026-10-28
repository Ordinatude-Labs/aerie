//! Projects: the identifier work is attributed to.
//!
//! A project here is a name and an identifier. The full model in §7.45 adds
//! repositories, criteria, and budgets; this is the part an API key can be bound to and
//! a request can name, so an audit row can say which client's work an action was.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{Row, SqlitePool};

/// One project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Project {
    /// The identifier.
    pub id: String,
    /// The unique name.
    pub name: String,
}

/// Adds one project.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or already used name.
pub async fn create(pool: &SqlitePool, name: &str) -> Result<Project> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a project needs a name".to_owned()));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(format!(
            "the project name {name} holds a character that a header cannot carry; use \
             letters, digits, - and _"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO projects (id, name, created_at) VALUES (?, ?, ?)")
        .bind(&id)
        .bind(name)
        .bind(now_unix())
        .execute(pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                AerieError::Invalid(format!("a project named {name} already exists"))
            }
            other => AerieError::Storage(format!("project: {other}")),
        })?;
    Ok(Project {
        id,
        name: name.to_owned(),
    })
}

/// Returns one project by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no project has that name.
pub async fn get(pool: &SqlitePool, name: &str) -> Result<Project> {
    let row = sqlx::query("SELECT id, name FROM projects WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("project {name}")))?;
    Ok(Project {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
    })
}

/// Returns every project, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &SqlitePool) -> Result<Vec<Project>> {
    let rows = sqlx::query("SELECT id, name FROM projects ORDER BY name")
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Project {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
            })
        })
        .collect()
}

/// Binds a key to a project, or clears the binding.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown key or project.
pub async fn bind_key(pool: &SqlitePool, key_id: &str, project: Option<&str>) -> Result<()> {
    let project_id = match project {
        Some(name) => Some(get(pool, name).await?.id),
        None => None,
    };
    let result = sqlx::query("UPDATE api_keys SET project_id = ? WHERE id = ?")
        .bind(project_id)
        .bind(key_id)
        .execute(pool)
        .await?;
    if result.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("api key {key_id}")));
    }
    Ok(())
}

/// Returns the project name a key is bound to, when one is.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn project_of_key(pool: &SqlitePool, key_id: &str) -> Result<Option<String>> {
    let name: Option<Option<String>> = sqlx::query_scalar(
        "SELECT projects.name FROM api_keys LEFT JOIN projects ON projects.id = api_keys.project_id \
         WHERE api_keys.id = ?",
    )
    .bind(key_id)
    .fetch_optional(pool)
    .await?;
    Ok(name.flatten())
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
    async fn a_project_is_created_once_and_read_back() {
        let store = store().await;
        let created = create(store.pool(), "acme").await.unwrap();
        assert_eq!(get(store.pool(), "acme").await.unwrap(), created);
        assert_eq!(list(store.pool()).await.unwrap(), vec![created]);
        let error = create(store.pool(), "acme").await.unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_name_a_header_cannot_carry_is_refused() {
        let store = store().await;
        let error = create(store.pool(), "acme corp").await.unwrap_err();
        assert!(error.to_string().contains("header"), "{error}");
        assert!(create(store.pool(), "  ").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_is_bound_to_one_project_and_can_be_unbound() {
        let store = store().await;
        let owner = crate::current_owner(store.pool()).await.unwrap();
        let key = crate::api_keys::issue(store.pool(), &owner.user_id.to_string(), "label")
            .await
            .unwrap();
        create(store.pool(), "acme").await.unwrap();

        assert_eq!(project_of_key(store.pool(), &key.id).await.unwrap(), None);
        bind_key(store.pool(), &key.id, Some("acme")).await.unwrap();
        assert_eq!(
            project_of_key(store.pool(), &key.id).await.unwrap(),
            Some("acme".to_owned())
        );
        bind_key(store.pool(), &key.id, None).await.unwrap();
        assert_eq!(project_of_key(store.pool(), &key.id).await.unwrap(), None);
        // An unknown project is refused and leaves the binding alone.
        bind_key(store.pool(), &key.id, Some("acme")).await.unwrap();
        assert!(bind_key(store.pool(), &key.id, Some("nope")).await.is_err());
        assert_eq!(
            project_of_key(store.pool(), &key.id).await.unwrap(),
            Some("acme".to_owned())
        );
        store.close().await;
    }
}
