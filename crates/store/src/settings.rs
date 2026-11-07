//! One row per preference that is not worth a table of its own.
//!
//! The `settings` table has held capability grants, fleet holds, and backup targets since it was
//! created, each with its own key and its own readers. This module owns the simplest of them: the
//! installation's name, which is the one preference a person sets in the first minute and expects
//! to see afterwards.

use aerie_core::Result;
use sqlx::{AnyPool, Row as _};

/// The key the installation's name is stored under.
pub const APP_NAME_KEY: &str = "app_name";

/// The name a hub calls itself before anybody changes it.
pub const DEFAULT_APP_NAME: &str = "Aerie";

/// Reads the installation's name, or [`DEFAULT_APP_NAME`] when it has never been set.
///
/// A blank stored value reads as the default, because an empty name is not a name and a surface
/// that shows one would look broken rather than renamed.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn app_name(pool: &AnyPool) -> Result<String> {
    stored(pool, APP_NAME_KEY).await.map(|name| match name {
        Some(name) if !name.trim().is_empty() => name,
        _ => DEFAULT_APP_NAME.to_owned(),
    })
}

/// Stores the installation's name.
///
/// The name is trimmed and capped, because it is drawn in a title and a navigation bar and a
/// paragraph pasted into the field would be a layout failure rather than a rename.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the name is empty or longer than
/// [`MAX_APP_NAME`], and [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_app_name(pool: &AnyPool, name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(aerie_core::AerieError::Invalid(
            "a name is at least one character".to_owned(),
        ));
    }
    if name.chars().count() > MAX_APP_NAME {
        return Err(aerie_core::AerieError::Invalid(format!(
            "a name is at most {MAX_APP_NAME} characters"
        )));
    }
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(APP_NAME_KEY)
    .bind(name)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(name.to_owned())
}

/// The name's longest allowed length, in characters.
pub const MAX_APP_NAME: usize = 40;

/// Reads one settings value.
async fn stored(pool: &AnyPool, key: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|row| row.try_get::<String, _>("value").ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_name_that_was_never_set_reads_as_the_default() {
        let store = crate::Store::open_memory().await.unwrap();
        assert_eq!(app_name(store.pool()).await.unwrap(), DEFAULT_APP_NAME);
    }

    #[tokio::test]
    async fn a_name_survives_and_is_trimmed() {
        let store = crate::Store::open_memory().await.unwrap();
        let stored = set_app_name(store.pool(), "  Sentinel  ").await.unwrap();
        assert_eq!(stored, "Sentinel");
        assert_eq!(app_name(store.pool()).await.unwrap(), "Sentinel");
    }

    #[tokio::test]
    async fn an_empty_name_is_refused_and_does_not_blank_the_stored_one() {
        let store = crate::Store::open_memory().await.unwrap();
        set_app_name(store.pool(), "Sentinel").await.unwrap();
        assert!(set_app_name(store.pool(), "   ").await.is_err());
        assert_eq!(app_name(store.pool()).await.unwrap(), "Sentinel");
    }
}
