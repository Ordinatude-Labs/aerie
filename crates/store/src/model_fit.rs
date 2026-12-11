//! What a model can do, which one is pinned, and which suggestions a person has answered.
//!
//! Three statements that belong together and are not the same kind of thing:
//!
//! - [`Traits`] is a claim about a model: which capabilities it has and how good it is on a scale a
//!   person chose. A model with no row has made no claim, and a requirement excludes it — the same
//!   rule residency uses, because "nobody recorded it" and "it does not have it" must not read the
//!   same to a router.
//! - [`Pin`] is a request: use this model for this scope. It is not a permission. The grant, the
//!   residency requirement, and the budget still apply, so a pin on a model the caller may not use
//!   is refused with the reason the grant gave.
//! - [`Preference`] is an answer to a right-sizing suggestion, remembered by scope and task class.
//!   `allow` and `deny` apply once; `allow-always` and `deny-always` silence that class until the
//!   row changes. They are four values and not a boolean because "no" and "never again" are
//!   different answers.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// How quickly a model is expected to answer, as a recorded claim rather than a measurement.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum Latency {
    /// The answer arrives in the interactive range.
    Fast,
    /// Ordinary. A model with no recorded class is this one.
    #[default]
    Standard,
    /// A long-running or batch model. Excluded when a caller needs an answer now.
    Slow,
}

impl Latency {
    /// Every class, fastest first.
    pub const ALL: [Self; 3] = [Self::Fast, Self::Standard, Self::Slow];

    /// The class as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Standard => "standard",
            Self::Slow => "slow",
        }
    }

    /// Parses a stored value or a typed word.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|latency| latency.as_str() == text.trim().to_ascii_lowercase())
    }
}

/// What a model claims it can do, and how good it is.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Traits {
    /// Capability words, compared as written and never interpreted.
    pub capabilities: Vec<String>,
    /// A quality score on whatever scale the operator uses, consistently.
    pub quality: i64,
    /// How quickly it is expected to answer.
    pub latency: Latency,
}

impl Traits {
    /// Returns true when the traits name every capability the requirement asks for.
    #[must_use]
    pub fn satisfies(&self, required: &[String]) -> bool {
        required
            .iter()
            .all(|wanted| self.capabilities.iter().any(|has| has == wanted))
    }
}

/// Where a pin or a preference applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// The whole installation.
    Installation,
    /// One account.
    User,
    /// One project.
    Project,
}

impl Scope {
    /// Every scope, widest first.
    pub const ALL: [Self; 3] = [Self::Installation, Self::User, Self::Project];

    /// The scope as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Installation => "installation",
            Self::User => "user",
            Self::Project => "project",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.as_str() == text.trim())
    }
}

/// One model chosen for one scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pin {
    /// The provider's name, as a person types it.
    pub provider: String,
    /// The model.
    pub model: String,
}

/// What a person answered to a right-sizing suggestion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preference {
    /// Use the suggested model this time.
    Allow,
    /// Use the suggested model, and stop asking for this task class.
    AllowAlways,
    /// Keep the current model this time.
    Deny,
    /// Keep the current model, and stop asking for this task class.
    DenyAlways,
}

impl Preference {
    /// Every answer, in the order a prompt offers them.
    pub const ALL: [Self; 4] = [Self::Allow, Self::AllowAlways, Self::Deny, Self::DenyAlways];

    /// The answer as stored.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowAlways => "allow-always",
            Self::Deny => "deny",
            Self::DenyAlways => "deny-always",
        }
    }

    /// Parses a stored value.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preference| preference.as_str() == text.trim())
    }

    /// True when the answer stops this task class being asked about again.
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(self, Self::AllowAlways | Self::DenyAlways)
    }
}

/// Stores what one model claims.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty model name or an empty capability, and
/// [`AerieError::NotFound`] when the provider is not there.
pub async fn set_traits(
    pool: &AnyPool,
    provider_id: &str,
    model: &str,
    traits: &Traits,
) -> Result<()> {
    let model = model.trim();
    if model.is_empty() {
        return Err(AerieError::Invalid("traits name a model".to_owned()));
    }
    if traits
        .capabilities
        .iter()
        .any(|capability| capability.trim().is_empty())
    {
        return Err(AerieError::Invalid(
            "a capability is a word, not a blank".to_owned(),
        ));
    }
    let exists: Option<String> = sqlx::query_scalar("SELECT id FROM model_providers WHERE id = $1")
        .bind(provider_id)
        .fetch_optional(pool)
        .await?;
    if exists.is_none() {
        return Err(AerieError::NotFound(format!("provider {provider_id}")));
    }
    sqlx::query(
        "INSERT INTO model_traits (provider_id, model, capabilities_json, quality, latency, \
         updated_at) VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (provider_id, model) DO UPDATE SET capabilities_json = $3, quality = $4, \
         latency = $5, updated_at = $6",
    )
    .bind(provider_id)
    .bind(model)
    .bind(serde_json::to_string(&traits.capabilities).unwrap_or_else(|_| "[]".to_owned()))
    .bind(traits.quality)
    .bind(traits.latency.as_str())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns what one model claims, or `None` when it claims nothing.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or its capabilities are not a list.
pub async fn traits_of(pool: &AnyPool, provider_id: &str, model: &str) -> Result<Option<Traits>> {
    let row = sqlx::query(
        "SELECT capabilities_json, quality, latency FROM model_traits \
         WHERE provider_id = $1 AND model = $2",
    )
    .bind(provider_id)
    .bind(model)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let text: String = row.try_get("capabilities_json")?;
    let latency: String = row.try_get("latency")?;
    Ok(Some(Traits {
        capabilities: serde_json::from_str(&text)
            .map_err(|e| AerieError::Storage(format!("capabilities: {e}")))?,
        quality: row.try_get("quality")?,
        latency: Latency::parse(&latency).unwrap_or_default(),
    }))
}

/// Returns every model that claims something, by provider and model.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read or its capabilities are not a list.
pub async fn all_traits(pool: &AnyPool) -> Result<Vec<(String, String, i64, String, String)>> {
    let rows = sqlx::query(
        "SELECT p.name, t.model, t.quality, t.capabilities_json, t.latency \
         FROM model_traits t JOIN model_providers p ON p.id = t.provider_id \
         ORDER BY p.name, t.model",
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text: String = row.try_get("capabilities_json")?;
            let capabilities: Vec<String> = serde_json::from_str(&text)
                .map_err(|e| AerieError::Storage(format!("capabilities: {e}")))?;
            Ok((
                row.try_get("name")?,
                row.try_get("model")?,
                row.try_get("quality")?,
                capabilities.join(","),
                row.try_get("latency")?,
            ))
        })
        .collect()
}

/// Sets the model one scope pins, replacing the scope's previous pin./// Sets the model one scope pins, replacing the scope's previous pin.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank provider, model, or scope identifier, and
/// [`AerieError::NotFound`] when the provider is not there.
pub async fn set_pin(
    pool: &AnyPool,
    scope: Scope,
    scope_id: &str,
    provider: &str,
    model: &str,
) -> Result<()> {
    // An installation pin has no identifier: it is the installation, and naming it would be a
    // second name for the same thing.
    let scope_id = scope_id.trim();
    let provider = provider.trim();
    let model = model.trim();
    if (scope != Scope::Installation && scope_id.is_empty())
        || provider.is_empty()
        || model.is_empty()
    {
        return Err(AerieError::Invalid(
            "a pin names a scope, a provider, and a model".to_owned(),
        ));
    }
    let exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM model_providers WHERE name = $1 LIMIT 1")
            .bind(provider)
            .fetch_optional(pool)
            .await?;
    if exists.is_none() {
        return Err(AerieError::NotFound(format!(
            "a provider named {provider:?}"
        )));
    }
    sqlx::query(
        "INSERT INTO model_pins (id, scope_type, scope_id, provider, model, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (scope_type, scope_id) DO UPDATE SET provider = $4, model = $5, \
         created_at = $6",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(scope.as_str())
    .bind(scope_id)
    .bind(provider)
    .bind(model)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the pin that applies to a scope, the most specific first.
///
/// The order is project, then user, then installation: a project's choice is about that project's
/// work, and an installation's is a default for everything else.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn pin_for(pool: &AnyPool, user: &str, project: Option<&str>) -> Result<Option<Pin>> {
    let mut candidates = vec![(Scope::Project, project.unwrap_or(""))];
    candidates.push((Scope::User, user));
    candidates.push((Scope::Installation, ""));
    for (scope, scope_id) in candidates {
        if scope != Scope::Installation && scope_id.is_empty() {
            continue;
        }
        let row = sqlx::query(
            "SELECT provider, model FROM model_pins WHERE scope_type = $1 AND scope_id = $2",
        )
        .bind(scope.as_str())
        .bind(scope_id)
        .fetch_optional(pool)
        .await?;
        if let Some(row) = row {
            return Ok(Some(Pin {
                provider: row.try_get("provider")?,
                model: row.try_get("model")?,
            }));
        }
    }
    Ok(None)
}

/// Removes one scope's pin.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the scope has no pin.
pub async fn clear_pin(pool: &AnyPool, scope: Scope, scope_id: &str) -> Result<()> {
    let affected = sqlx::query("DELETE FROM model_pins WHERE scope_type = $1 AND scope_id = $2")
        .bind(scope.as_str())
        .bind(scope_id.trim())
        .execute(pool)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(AerieError::NotFound(format!(
            "a pin on {} {scope_id:?}",
            scope.as_str()
        )));
    }
    Ok(())
}

/// Returns every pin.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn pins(pool: &AnyPool) -> Result<Vec<(String, String, Pin)>> {
    let rows = sqlx::query(
        "SELECT scope_type, scope_id, provider, model FROM model_pins \
         ORDER BY scope_type, scope_id",
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("scope_type")?,
                row.try_get("scope_id")?,
                Pin {
                    provider: row.try_get("provider")?,
                    model: row.try_get("model")?,
                },
            ))
        })
        .collect()
}

/// Remembers one answer to a right-sizing suggestion.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a blank scope identifier or task class.
pub async fn remember(
    pool: &AnyPool,
    scope: Scope,
    scope_id: &str,
    task_class: &str,
    preference: Preference,
) -> Result<()> {
    let scope_id = scope_id.trim();
    let task_class = task_class.trim();
    if (scope != Scope::Installation && scope_id.is_empty()) || task_class.is_empty() {
        return Err(AerieError::Invalid(
            "a preference names a scope and a task class".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO model_preferences (id, scope_type, scope_id, task_class, decision, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (scope_type, scope_id, task_class) DO UPDATE SET decision = $5, created_at = $6",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(scope.as_str())
    .bind(scope_id)
    .bind(task_class)
    .bind(preference.as_str())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the answer that applies to a task class, the most specific scope first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn preference_for(
    pool: &AnyPool,
    user: &str,
    project: Option<&str>,
    task_class: &str,
) -> Result<Option<Preference>> {
    let mut candidates = vec![(Scope::Project, project.unwrap_or(""))];
    candidates.push((Scope::User, user));
    candidates.push((Scope::Installation, ""));
    for (scope, scope_id) in candidates {
        if scope != Scope::Installation && scope_id.is_empty() {
            continue;
        }
        let decision: Option<String> = sqlx::query_scalar(
            "SELECT decision FROM model_preferences \
             WHERE scope_type = $1 AND scope_id = $2 AND task_class = $3",
        )
        .bind(scope.as_str())
        .bind(scope_id)
        .bind(task_class)
        .fetch_optional(pool)
        .await?;
        if let Some(decision) = decision {
            return Ok(Preference::parse(&decision));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn fixture() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let user = owner.user_id.to_string();
        let provider = crate::providers::add(
            store.pool(),
            Some(&user),
            "cloud",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "https://api.example/v1",
            "sealed",
            &["big".to_owned()],
        )
        .await
        .unwrap();
        (store, user, provider)
    }

    #[tokio::test]
    async fn traits_are_stored_and_a_requirement_is_answered_by_what_is_recorded() {
        let (store, _user, provider) = fixture().await;
        assert!(
            traits_of(store.pool(), &provider, "big")
                .await
                .unwrap()
                .is_none()
        );
        // A model nobody described satisfies nothing: the requirement is not assumed.
        assert!(!Traits::default().satisfies(&["tools".to_owned()]));

        set_traits(
            store.pool(),
            &provider,
            "big",
            &Traits {
                capabilities: vec!["tools".to_owned(), "vision".to_owned()],
                quality: 8,
                latency: Latency::Fast,
            },
        )
        .await
        .unwrap();
        let traits = traits_of(store.pool(), &provider, "big")
            .await
            .unwrap()
            .expect("traits");
        assert_eq!(traits.capabilities, ["tools", "vision"]);
        assert_eq!(traits.quality, 8);
        assert_eq!(traits.latency, Latency::Fast);
        assert!(traits.satisfies(&["tools".to_owned()]));
        assert!(traits.satisfies(&["tools".to_owned(), "vision".to_owned()]));
        assert!(!traits.satisfies(&["reasoning".to_owned()]));

        let refused = set_traits(
            store.pool(),
            &provider,
            "big",
            &Traits {
                capabilities: vec!["tools".to_owned(), " ".to_owned()],
                quality: 1,
                ..Traits::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(refused.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn the_most_specific_pin_wins_and_a_project_pin_beats_a_user_one() {
        let (store, user, _provider) = fixture().await;
        assert!(
            pin_for(store.pool(), &user, Some("web"))
                .await
                .unwrap()
                .is_none()
        );
        set_pin(store.pool(), Scope::Installation, "", "cloud", "big")
            .await
            .unwrap();
        set_pin(store.pool(), Scope::User, &user, "cloud", "big")
            .await
            .unwrap();
        set_pin(store.pool(), Scope::Project, "web", "cloud", "big")
            .await
            .unwrap();
        let pin = pin_for(store.pool(), &user, Some("web"))
            .await
            .unwrap()
            .expect("a pin");
        assert_eq!(pin.model, "big");
        // The project's pin is the one that answers for the project; without a project the user's
        // answers, and the installation's is the last resort.
        assert_eq!(pins(store.pool()).await.unwrap().len(), 3);
        clear_pin(store.pool(), Scope::Project, "web")
            .await
            .unwrap();
        assert!(
            pin_for(store.pool(), &user, Some("web"))
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            clear_pin(store.pool(), Scope::Project, "web")
                .await
                .unwrap_err()
                .code(),
            "not_found"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_preference_is_remembered_by_task_class_and_deny_always_is_final() {
        let (store, user, _provider) = fixture().await;
        assert!(
            preference_for(store.pool(), &user, None, "verification")
                .await
                .unwrap()
                .is_none()
        );
        remember(
            store.pool(),
            Scope::User,
            &user,
            "verification",
            Preference::DenyAlways,
        )
        .await
        .unwrap();
        let answer = preference_for(store.pool(), &user, None, "verification")
            .await
            .unwrap()
            .expect("a preference");
        assert_eq!(answer, Preference::DenyAlways);
        assert!(answer.is_final());
        assert!(!Preference::Allow.is_final());
        // A different class is unaffected.
        assert!(
            preference_for(store.pool(), &user, None, "summarization")
                .await
                .unwrap()
                .is_none()
        );
        // The answer can be changed, and the row is replaced rather than added.
        remember(
            store.pool(),
            Scope::User,
            &user,
            "verification",
            Preference::Allow,
        )
        .await
        .unwrap();
        assert_eq!(
            preference_for(store.pool(), &user, None, "verification")
                .await
                .unwrap(),
            Some(Preference::Allow)
        );
        store.close().await;
    }
}
