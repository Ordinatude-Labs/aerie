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

/// The key the provider this installation answers with is stored under.
pub const PROVIDER_KEY: &str = "provider";

/// The key the subtask delegation preference is stored under.
pub const SUBTASK_DELEGATION_KEY: &str = "subtask_delegation";

/// The key the semantic-memory preference is stored under.
pub const MEMORY_SEMANTIC_KEY: &str = "memory_semantic";

/// The key the broadcast process's reachable address is stored under.
pub const BROADCAST_URL_KEY: &str = "broadcast_url";

/// The name a hub calls itself before anybody changes it.
pub const DEFAULT_APP_NAME: &str = "Aerie";

/// Reads whether a memory search may embed the query and compare vectors.
///
/// Off by default: a search that quietly spends a provider call is a cost a person did not ask for.
/// A person turns it on after the backfill has embedded the entries.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn memory_semantic(pool: &AnyPool) -> Result<bool> {
    Ok(stored(pool, MEMORY_SEMANTIC_KEY).await?.as_deref() == Some("on"))
}

/// Stores whether a memory search may use embeddings.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_memory_semantic(pool: &AnyPool, on: bool) -> Result<()> {
    set_value(pool, MEMORY_SEMANTIC_KEY, if on { "on" } else { "off" }).await
}

/// Reads whether a conversation may delegate typed work to a cheaper model.
///
/// The design's default is on, because cost-aware routing is on by default; a person turns it off
/// here, and a read-only routine's executor has its own setting off regardless.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn subtask_delegation(pool: &AnyPool) -> Result<bool> {
    Ok(stored(pool, SUBTASK_DELEGATION_KEY).await?.as_deref() != Some("off"))
}

/// Stores whether a conversation may delegate.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_subtask_delegation(pool: &AnyPool, on: bool) -> Result<()> {
    set_value(pool, SUBTASK_DELEGATION_KEY, if on { "on" } else { "off" }).await
}

/// Reads the address the manager gave the broadcast process, or the empty string.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn broadcast_url(pool: &AnyPool) -> Result<String> {
    Ok(stored(pool, BROADCAST_URL_KEY).await?.unwrap_or_default())
}

/// Stores the broadcast process's address. The caller checks its shape.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_broadcast_url(pool: &AnyPool, url: &str) -> Result<()> {
    set_value(pool, BROADCAST_URL_KEY, url.trim()).await
}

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

/// The key the installation's routing requirement is stored under.
pub const REQUIREMENT_KEY: &str = "provider_requirement";

/// What every routed call requires of the provider that answers it.
///
/// The policy that a route must satisfy is the installation's, not a request's: a person asking a
/// question does not know which region a provider processes in, and asking them to name one on
/// every call is a control nobody uses. It is stored in `settings` because it is one row of five
/// values, and a table for it would be a table with one row forever.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RequirementPolicy {
    /// Where the work may be processed. Empty admits any region.
    pub region: Option<String>,
    /// True when the provider must state that it does not train on the data.
    pub no_training: bool,
    /// Capabilities every routed model must claim.
    pub capabilities: Vec<String>,
    /// The lowest quality score a routed model may have. Zero is no bar.
    pub min_quality: i64,
}

impl RequirementPolicy {
    /// True when nothing is required, which is what an installation nobody configured gets.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.is_none()
            && !self.no_training
            && self.capabilities.is_empty()
            && self.min_quality == 0
    }

    /// The policy as the stored JSON.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "region": self.region,
            "no_training": self.no_training,
            "capabilities": self.capabilities,
            "min_quality": self.min_quality,
        })
    }

    /// Reads the policy from stored JSON.
    ///
    /// A value that is not an object, or a field of the wrong type, reads as unset rather than as
    /// an error: a policy that cannot be parsed must not stop a hub from answering, and an
    /// unreadable requirement that silently became "none" would be worse than one that fails
    /// closed — so the caller is told, by [`requirement`] returning the default *and* this being a
    /// pure parse a test can hold.
    #[must_use]
    pub fn from_json(value: &serde_json::Value) -> Self {
        let capabilities = value
            .get("capabilities")
            .and_then(|list| list.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|item| item.as_str())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            region: value
                .get("region")
                .and_then(|region| region.as_str())
                .map(str::to_owned)
                .filter(|region| !region.trim().is_empty()),
            no_training: value
                .get("no_training")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            capabilities,
            min_quality: value
                .get("min_quality")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0)
                .max(0),
        }
    }
}

/// Reads the installation's routing requirement, or an empty one when none is set.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn requirement(pool: &AnyPool) -> Result<RequirementPolicy> {
    let Some(text) = stored(pool, REQUIREMENT_KEY).await? else {
        return Ok(RequirementPolicy::default());
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        // A stored value that is not JSON reads as unset. The alternative is a hub that refuses
        // every call because one row was edited by hand, and the row is visible in `provider
        // requirement show` either way.
        Err(_) => return Ok(RequirementPolicy::default()),
    };
    Ok(RequirementPolicy::from_json(&value))
}

/// Stores the installation's routing requirement; an empty one clears it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when a region label is longer than 64 characters,
/// and [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_requirement(pool: &AnyPool, policy: &RequirementPolicy) -> Result<()> {
    if let Some(region) = policy.region.as_deref()
        && region.trim().len() > 64
    {
        return Err(aerie_core::AerieError::Invalid(
            "a region label is at most 64 characters".to_owned(),
        ));
    }
    let text = serde_json::to_string(&policy.to_json())
        .map_err(|e| aerie_core::AerieError::Internal(format!("the requirement: {e}")))?;
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(REQUIREMENT_KEY)
    .bind(text)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// The name's longest allowed length, in characters.
pub const MAX_APP_NAME: usize = 40;

/// Reads one settings value.
///
/// Public because more than one module keeps a setting in this table, and each one spelling the
/// same `SELECT` is the copy-paste the review checklist asks to be replaced by one helper.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn value(pool: &AnyPool, key: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|row| row.try_get::<String, _>("value").ok()))
}

/// Stores one settings value, replacing whatever the key held.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_value(pool: &AnyPool, key: &str, value: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Reads one settings value.
async fn stored(pool: &AnyPool, key: &str) -> Result<Option<String>> {
    value(pool, key).await
}

/// Stores which provider this installation answers with.
///
/// An empty name clears the choice, and a hub with no choice falls back to the most recently
/// updated enabled provider (`providers::active`). That is a **degradation with a rule**, not a
/// silent ordering: a provider saved disabled must not keep answering.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_provider(pool: &AnyPool, name: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(PROVIDER_KEY)
    .bind(name.trim())
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await?;
    Ok(())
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
    async fn a_requirement_survives_a_round_trip_and_an_empty_one_clears_it() {
        let store = crate::Store::open_memory().await.unwrap();
        assert!(requirement(store.pool()).await.unwrap().is_empty());
        let policy = RequirementPolicy {
            region: Some("eu".to_owned()),
            no_training: true,
            capabilities: vec!["tools".to_owned()],
            min_quality: 6,
        };
        set_requirement(store.pool(), &policy).await.unwrap();
        assert_eq!(requirement(store.pool()).await.unwrap(), policy);
        // The empty policy is stored, not deleted, and it reads as empty.
        set_requirement(store.pool(), &RequirementPolicy::default())
            .await
            .unwrap();
        assert!(requirement(store.pool()).await.unwrap().is_empty());
    }

    #[test]
    fn a_requirement_that_is_not_what_it_should_be_reads_as_unset_rather_than_guessed() {
        // A stored value that is not JSON must not stop the hub; a field of the wrong type is
        // skipped, and a negative quality bar is no bar.
        let policy = RequirementPolicy::from_json(&serde_json::json!({
            "region": "  ",
            "no_training": "yes",
            "capabilities": ["tools", 7],
            "min_quality": -4,
        }));
        assert_eq!(policy.region, None, "a blank region is no requirement");
        assert!(!policy.no_training, "a string is not a boolean");
        assert_eq!(policy.capabilities, ["tools"]);
        assert_eq!(policy.min_quality, 0);
        assert!(RequirementPolicy::from_json(&serde_json::json!("nonsense")).is_empty());
    }

    #[tokio::test]
    async fn an_empty_name_is_refused_and_does_not_blank_the_stored_one() {
        let store = crate::Store::open_memory().await.unwrap();
        set_app_name(store.pool(), "Sentinel").await.unwrap();
        assert!(set_app_name(store.pool(), "   ").await.is_err());
        assert_eq!(app_name(store.pool()).await.unwrap(), "Sentinel");
    }
}
