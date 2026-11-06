//! Where a bundle hash is read from, on the Git host.
//!
//! The v1 path takes the expected hash from a flag (§7.49.192). A source is one Git host, one
//! repository, and the status context the build posts the bundle hash under, with a token that is
//! sealed before it is written. The hub reads the hash from there instead of from the caller.
//!
//! A token is sealed by the caller: [`add`] never sees the plaintext, and [`Source::sealed`] is
//! what [`crate::secret_store::SecretStore::open`] was built for.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;
use sqlx::Row;

/// One row of `commit_status_sources`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    /// The row identifier.
    pub id: String,
    /// The name a command uses to name this source.
    pub name: String,
    /// The Git host's API name, for example `api.github.com`.
    pub host: String,
    /// The repository owner or organisation.
    pub owner: String,
    /// The repository name.
    pub repo: String,
    /// The commit status context that carries the bundle hash, for example `aerie/bundle`.
    pub context: String,
    /// The token, sealed with the master key.
    pub sealed: String,
    /// The account that added the source, when it is known.
    pub created_by: Option<String>,
    /// When the source was added.
    pub created_at: i64,
}

/// The fields of a new source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct New<'a> {
    /// The name a command uses to name this source.
    pub name: &'a str,
    /// The Git host's API name.
    pub host: &'a str,
    /// The repository owner or organisation.
    pub owner: &'a str,
    /// The repository name.
    pub repo: &'a str,
    /// The commit status context.
    pub context: &'a str,
    /// The token, already sealed.
    pub sealed: &'a str,
    /// The account that added it.
    pub created_by: Option<&'a str>,
}

/// Returns true when a value is one path component of a repository URL.
///
/// The owner and the repository go into a request path, so a value that holds a dot-dot or a
/// control character would move the request somewhere else. The set is what a host allows in an
/// owner or a repository name, which is narrower than what a person can type.
fn is_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Returns true when a value can be a host name.
fn is_host(value: &str) -> bool {
    !value.trim().is_empty()
        && !value.contains("://")
        && !value.contains('/')
        && !value.chars().any(char::is_control)
}

/// Adds a source.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a field is empty or holds a character it cannot carry, or
/// when the name is taken, and [`AerieError::Storage`] when the write fails.
pub async fn add(pool: &AnyPool, new: New<'_>) -> Result<Source> {
    let name = new.name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "a commit status source needs a name".to_owned(),
        ));
    }
    if !is_host(new.host) {
        return Err(AerieError::Invalid(format!(
            "the host {} is not a host name; give the API name such as api.github.com",
            new.host
        )));
    }
    if !is_component(new.owner) {
        return Err(AerieError::Invalid(format!(
            "the repository owner {} is not one the host would accept",
            new.owner
        )));
    }
    if !is_component(new.repo) {
        return Err(AerieError::Invalid(format!(
            "the repository {} is not one the host would accept",
            new.repo
        )));
    }
    if new.context.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a commit status source needs the context the hash is posted under".to_owned(),
        ));
    }
    if new.sealed.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the token is sealed before it is written".to_owned(),
        ));
    }
    let taken: Option<String> =
        sqlx::query_scalar("SELECT name FROM commit_status_sources WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?;
    if let Some(taken) = taken {
        return Err(AerieError::Invalid(format!(
            "the commit status source {taken} already exists; remove it first"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = aerie_core::now_unix();
    sqlx::query(
        "INSERT INTO commit_status_sources \
             (id, name, host, owner, repo, context, sealed, created_by, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(name)
    .bind(new.host)
    .bind(new.owner)
    .bind(new.repo)
    .bind(new.context.trim())
    .bind(new.sealed)
    .bind(new.created_by)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(Source {
        id,
        name: name.to_owned(),
        host: new.host.to_owned(),
        owner: new.owner.to_owned(),
        repo: new.repo.to_owned(),
        context: new.context.trim().to_owned(),
        sealed: new.sealed.to_owned(),
        created_by: new.created_by.map(str::to_owned),
        created_at,
    })
}

/// Returns every source, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Source>> {
    let rows = sqlx::query("SELECT * FROM commit_status_sources ORDER BY created_at, name")
        .fetch_all(pool)
        .await?;
    rows.iter().map(row_to_source).collect()
}

/// Returns one source by name, and `None` when no source has that name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the read fails.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Option<Source>> {
    let row = sqlx::query("SELECT * FROM commit_status_sources WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(row_to_source).transpose()
}

/// Removes one source.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the name matches no source, and [`AerieError::Storage`]
/// when the delete fails.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<()> {
    let done = sqlx::query("DELETE FROM commit_status_sources WHERE name = $1")
        .bind(name)
        .execute(pool)
        .await?
        .rows_affected();
    if done == 0 {
        return Err(AerieError::NotFound(format!(
            "no commit status source is named {name}"
        )));
    }
    Ok(())
}

fn row_to_source(row: &sqlx::any::AnyRow) -> Result<Source> {
    Ok(Source {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        host: row.try_get("host")?,
        owner: row.try_get("owner")?,
        repo: row.try_get("repo")?,
        context: row.try_get("context")?,
        sealed: row.try_get("sealed")?,
        created_by: row.try_get("created_by")?,
        created_at: row.try_get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source<'a>(name: &'a str) -> New<'a> {
        New {
            name,
            host: "api.github.com",
            owner: "Ordinatude-Labs",
            repo: "aerie",
            context: "aerie/bundle",
            sealed: "v1:sealed",
            created_by: None,
        }
    }

    #[tokio::test]
    async fn a_source_is_read_back_by_name() {
        let store = crate::Store::open_memory().await.unwrap();
        let added = add(store.pool(), source("ci")).await.unwrap();
        assert_eq!(added.name, "ci");
        let found = get(store.pool(), "ci").await.unwrap().unwrap();
        assert_eq!(found, added);
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
        remove(store.pool(), "ci").await.unwrap();
        assert!(get(store.pool(), "ci").await.unwrap().is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_name_is_taken_once_and_a_bad_component_is_refused() {
        let store = crate::Store::open_memory().await.unwrap();
        add(store.pool(), source("ci")).await.unwrap();
        let again = add(store.pool(), source("ci")).await.unwrap_err();
        assert!(again.to_string().contains("already exists"), "{again}");
        // The owner and the repository go into a request path, so a value that would move the
        // request elsewhere is a refusal and not an escape.
        let mut escape = source("other");
        escape.repo = "../secrets";
        let refused = add(store.pool(), escape).await.unwrap_err();
        assert!(refused.to_string().contains("would accept"), "{refused}");
        let mut scheme = source("scheme");
        scheme.host = "http://api.github.com";
        let refused = add(store.pool(), scheme).await.unwrap_err();
        assert!(refused.to_string().contains("host name"), "{refused}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_missing_name_is_an_error_and_not_a_silence() {
        let store = crate::Store::open_memory().await.unwrap();
        let gone = remove(store.pool(), "nothing").await.unwrap_err();
        assert!(
            gone.to_string().contains("no commit status source"),
            "{gone}"
        );
        store.close().await;
    }
}
