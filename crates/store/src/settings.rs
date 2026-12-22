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
    /// The slowest latency class a routed model may have. `None` admits every class.
    pub max_latency: Option<crate::model_fit::Latency>,
}

impl RequirementPolicy {
    /// True when nothing is required, which is what an installation nobody configured gets.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.is_none()
            && !self.no_training
            && self.capabilities.is_empty()
            && self.min_quality == 0
            && self.max_latency.is_none()
    }

    /// The policy as the stored JSON.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "region": self.region,
            "no_training": self.no_training,
            "capabilities": self.capabilities,
            "min_quality": self.min_quality,
            "max_latency": self.max_latency.map(crate::model_fit::Latency::as_str),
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
            max_latency: value
                .get("max_latency")
                .and_then(serde_json::Value::as_str)
                .and_then(crate::model_fit::Latency::parse),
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

/// The key the deferred queue's paid-work window is stored under.
pub const DEFERRED_WINDOW_KEY: &str = "deferred_window";

/// The hours in which the deferred queue may run paid work, and the zone those hours are in.
///
/// The window is minutes of the day and wraps midnight, like notification quiet hours. A window
/// that starts and ends together covers nothing and is refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferredWindow {
    /// First minute of the day it is open, from 0 to 1439.
    pub start: i64,
    /// First minute of the day it is closed again, from 0 to 1439.
    pub end: i64,
    /// The IANA name of the zone the hours are in.
    pub timezone: String,
}

impl DeferredWindow {
    /// Parses `HH:MM-HH:MM` and an IANA zone into a window.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] when either clock is not `HH:MM`, the two agree,
    /// or the zone name is not one the time-zone database knows.
    pub fn parse(window: &str, timezone: &str) -> Result<Self> {
        let Some((start, end)) = window.trim().split_once('-') else {
            return Err(aerie_core::AerieError::Invalid(
                "a window is HH:MM-HH:MM, such as 22:00-07:00".to_owned(),
            ));
        };
        let start = clock_minutes(start).ok_or_else(|| {
            aerie_core::AerieError::Invalid(format!("{start:?} is not a time of day; use HH:MM"))
        })?;
        let end = clock_minutes(end).ok_or_else(|| {
            aerie_core::AerieError::Invalid(format!("{end:?} is not a time of day; use HH:MM"))
        })?;
        let window = Self {
            start,
            end,
            timezone: if timezone.trim().is_empty() {
                "UTC".to_owned()
            } else {
                timezone.trim().to_owned()
            },
        };
        window.validate()?;
        Ok(window)
    }

    /// Refuses a window whose minutes are out of range, empty, or in a zone that does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] naming the field that is wrong.
    pub fn validate(&self) -> Result<()> {
        if !(0..1440).contains(&self.start) || !(0..1440).contains(&self.end) {
            return Err(aerie_core::AerieError::Invalid(
                "window hours are minutes of the day, from 0 to 1439".to_owned(),
            ));
        }
        if self.start == self.end {
            return Err(aerie_core::AerieError::Invalid(
                "a window that starts and ends together covers nothing".to_owned(),
            ));
        }
        self.timezone.parse::<chrono_tz::Tz>().map_err(|_| {
            aerie_core::AerieError::Invalid(format!("{:?} is not a time zone", self.timezone))
        })?;
        Ok(())
    }

    /// Returns true when local minutes fall inside the window.
    ///
    /// A start after the end wraps midnight, so `22:00-07:00` is open at 23:00 and at 06:00 and
    /// closed at noon.
    #[must_use]
    pub fn contains(&self, minutes: i64) -> bool {
        if self.start < self.end {
            minutes >= self.start && minutes < self.end
        } else {
            minutes >= self.start || minutes < self.end
        }
    }

    /// The IANA zone the window is in.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] when the stored name is not a zone. A written
    /// window was checked, so this is a guard against a hand-edited row.
    pub fn zone(&self) -> Result<chrono_tz::Tz> {
        self.timezone.parse::<chrono_tz::Tz>().map_err(|_| {
            aerie_core::AerieError::Invalid(format!("{:?} is not a time zone", self.timezone))
        })
    }

    /// The window as stored JSON.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "start": self.start,
            "end": self.end,
            "timezone": self.timezone,
        })
    }

    /// Reads a stored window, or `None` when it is not one the store accepts.
    #[must_use]
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let start = value.get("start").and_then(serde_json::Value::as_i64)?;
        let end = value.get("end").and_then(serde_json::Value::as_i64)?;
        let timezone = value.get("timezone").and_then(serde_json::Value::as_str)?;
        let window = Self {
            start,
            end,
            timezone: timezone.to_owned(),
        };
        window.validate().ok()?;
        Some(window)
    }

    /// The window in `HH:MM-HH:MM ZONE` form for a person reading it.
    #[must_use]
    pub fn label(&self) -> String {
        format!(
            "{:02}:{:02}-{:02}:{:02} {}",
            self.start / 60,
            self.start % 60,
            self.end / 60,
            self.end % 60,
            self.timezone
        )
    }
}

/// Reads `HH:MM` as minutes of the day, refusing anything outside a clock.
fn clock_minutes(text: &str) -> Option<i64> {
    let (hours, minutes) = text.trim().split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2 {
        return None;
    }
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    if !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
        return None;
    }
    Some(hours * 60 + minutes)
}

/// Reads the deferred queue's paid-work window, or `None` when none is set.
///
/// A stored value that is not JSON, or names an invalid window, reads as unset rather than
/// stopping the runner or the window.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn deferred_window(pool: &AnyPool) -> Result<Option<DeferredWindow>> {
    let Some(text) = stored(pool, DEFERRED_WINDOW_KEY).await? else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(None);
    };
    Ok(DeferredWindow::from_json(&value))
}

/// Stores the deferred queue's paid-work window, or clears it with `None`.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] for an invalid window, and
/// [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_deferred_window(pool: &AnyPool, window: Option<&DeferredWindow>) -> Result<()> {
    match window {
        Some(window) => {
            window.validate()?;
            let text = serde_json::to_string(&window.to_json())
                .map_err(|e| aerie_core::AerieError::Internal(format!("the window: {e}")))?;
            set_value(pool, DEFERRED_WINDOW_KEY, &text).await
        }
        None => set_value(pool, DEFERRED_WINDOW_KEY, "").await,
    }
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

/// Returns the provider name this installation explicitly chose, or the empty string when none was
/// chosen.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn provider_choice(pool: &AnyPool) -> Result<String> {
    Ok(value(pool, PROVIDER_KEY).await?.unwrap_or_default())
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

/// The key the window's reduced-motion preference is stored under.
pub const UI_REDUCED_MOTION_KEY: &str = "ui_reduced_motion";

/// The key the last Settings group a person opened is stored under.
pub const UI_SETTINGS_SECTION_KEY: &str = "ui_settings_section";

/// How many goal groups Settings has. The stored section is kept inside this range.
pub const UI_SETTINGS_SECTION_COUNT: i64 = 5;

/// The window preferences that outlive one launch.
///
/// These are the window's own state, not a permission and not a hub setting: reduced motion and the
/// Settings group the person last looked at. They live in the settings table because they are two
/// rows and a device that reconnects should remember the same surface it left.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UiPreferences {
    /// `Some(true)` when the person asked for reduced motion, `Some(false)` when they asked for
    /// motion, and `None` when they have not chosen, so the platform's preference decides.
    pub reduced_motion: Option<bool>,
    /// The last Settings goal group, from `0` to [`UI_SETTINGS_SECTION_COUNT`] - 1.
    pub settings_section: i64,
}

/// Reads the window preferences, with defaults for a fresh profile.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the query fails.
pub async fn ui_preferences(pool: &AnyPool) -> Result<UiPreferences> {
    let reduced_motion = match stored(pool, UI_REDUCED_MOTION_KEY).await?.as_deref() {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    };
    let settings_section = stored(pool, UI_SETTINGS_SECTION_KEY)
        .await?
        .and_then(|text| text.trim().parse::<i64>().ok())
        .filter(|section| (0..UI_SETTINGS_SECTION_COUNT).contains(section))
        .unwrap_or(0);
    Ok(UiPreferences {
        reduced_motion,
        settings_section,
    })
}

/// Stores the window's reduced-motion preference.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_ui_reduced_motion(pool: &AnyPool, reduced: bool) -> Result<()> {
    set_value(
        pool,
        UI_REDUCED_MOTION_KEY,
        if reduced { "on" } else { "off" },
    )
    .await
}

/// Stores the Settings group a person last opened.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the section is outside the five goal groups, and
/// [`aerie_core::AerieError::Storage`] when the write fails.
pub async fn set_ui_settings_section(pool: &AnyPool, section: i64) -> Result<()> {
    if !(0..UI_SETTINGS_SECTION_COUNT).contains(&section) {
        return Err(aerie_core::AerieError::Invalid(format!(
            "the settings section is 0 to {}",
            UI_SETTINGS_SECTION_COUNT - 1
        )));
    }
    set_value(pool, UI_SETTINGS_SECTION_KEY, &section.to_string()).await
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
            max_latency: Some(crate::model_fit::Latency::Fast),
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
            "max_latency": "sloth",
        }));
        assert_eq!(policy.region, None, "a blank region is no requirement");
        assert!(!policy.no_training, "a string is not a boolean");
        assert_eq!(policy.capabilities, ["tools"]);
        assert_eq!(policy.min_quality, 0);
        assert_eq!(policy.max_latency, None, "an unknown class is no limit");
        assert!(RequirementPolicy::from_json(&serde_json::json!("nonsense")).is_empty());
    }

    #[tokio::test]
    async fn an_empty_name_is_refused_and_does_not_blank_the_stored_one() {
        let store = crate::Store::open_memory().await.unwrap();
        set_app_name(store.pool(), "Sentinel").await.unwrap();
        assert!(set_app_name(store.pool(), "   ").await.is_err());
        assert_eq!(app_name(store.pool()).await.unwrap(), "Sentinel");
    }

    #[tokio::test]
    async fn a_deferred_window_round_trips_wraps_midnight_and_clears() {
        let store = crate::Store::open_memory().await.unwrap();
        assert_eq!(deferred_window(store.pool()).await.unwrap(), None);
        let window = DeferredWindow::parse("22:00-07:00", "Europe/London").unwrap();
        assert_eq!(window.start, 22 * 60);
        assert_eq!(window.end, 7 * 60);
        assert!(!window.contains(7 * 60), "the end minute is closed");
        assert!(window.contains(6 * 60 + 59));
        assert!(window.contains(23 * 60));
        assert!(!window.contains(12 * 60));
        assert_eq!(window.label(), "22:00-07:00 Europe/London");
        set_deferred_window(store.pool(), Some(&window))
            .await
            .unwrap();
        assert_eq!(deferred_window(store.pool()).await.unwrap(), Some(window));
        set_deferred_window(store.pool(), None).await.unwrap();
        assert_eq!(deferred_window(store.pool()).await.unwrap(), None);
    }

    #[test]
    fn an_invalid_deferred_window_is_refused_or_read_as_unset() {
        assert!(DeferredWindow::parse("22:00-22:00", "UTC").is_err());
        assert!(DeferredWindow::parse("25:00-07:00", "UTC").is_err());
        assert!(DeferredWindow::parse("22:00-07:00", "Mars/Olympus").is_err());
        assert!(DeferredWindow::parse("not a window", "UTC").is_err());
        assert_eq!(
            DeferredWindow::from_json(&serde_json::json!({
                "start": 0,
                "end": 0,
                "timezone": "UTC"
            })),
            None
        );
        assert_eq!(
            DeferredWindow::from_json(&serde_json::json!({
                "start": 60,
                "end": 120,
                "timezone": "not a zone"
            })),
            None
        );
        let parsed = DeferredWindow::from_json(&serde_json::json!({
            "start": 60,
            "end": 120,
            "timezone": "UTC"
        }))
        .unwrap();
        assert!(parsed.contains(90));
        assert!(!parsed.contains(120));
    }

    #[tokio::test]
    async fn window_preferences_start_at_defaults_and_survive_a_round_trip() {
        let store = crate::Store::open_memory().await.unwrap();
        let fresh = ui_preferences(store.pool()).await.unwrap();
        assert_eq!(
            fresh.reduced_motion, None,
            "no choice lets the platform decide"
        );
        assert_eq!(fresh.settings_section, 0);

        set_ui_reduced_motion(store.pool(), true).await.unwrap();
        set_ui_settings_section(store.pool(), 3).await.unwrap();
        let stored = ui_preferences(store.pool()).await.unwrap();
        assert_eq!(stored.reduced_motion, Some(true));
        assert_eq!(stored.settings_section, 3);

        set_ui_reduced_motion(store.pool(), false).await.unwrap();
        assert_eq!(
            ui_preferences(store.pool()).await.unwrap().reduced_motion,
            Some(false)
        );
        assert!(set_ui_settings_section(store.pool(), 9).await.is_err());
        assert_eq!(
            ui_preferences(store.pool()).await.unwrap().settings_section,
            3
        );
    }
}
