//! Which model answers which kind of work: the planner, the worker, and the utility calls.
//!
//! A role is a **stored choice, not a permission**. It names a provider and a model the installation
//! prefers for that work, and every rule that decides whether a call may happen — the grant, the
//! residency requirement, the capability bar, the budget — still applies when the role's model is
//! used. A role cannot admit a model the router would refuse.
//!
//! Three roles, and no more for now: the design names planner, worker, and utility. The store refuses
//! any other word, so a role read from a hand-edited row cannot silently become a fourth kind of
//! work.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// One kind of work whose model the installation chooses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    /// The model that plans a task and decides the steps.
    Planner,
    /// The model that does a step.
    Worker,
    /// The model called for short utility work such as summarising or tagging.
    Utility,
}

impl Role {
    /// Every role, in the order the surface draws them.
    pub const ALL: [Self; 3] = [Self::Planner, Self::Worker, Self::Utility];

    /// The role as stored and as a person types it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Worker => "worker",
            Self::Utility => "utility",
        }
    }

    /// Reads a role, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == text.trim().to_ascii_lowercase())
    }
}

/// One stored choice: a role, the provider that serves the model, and the model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Assignment {
    /// Which kind of work.
    pub role: Role,
    /// The provider name.
    pub provider: String,
    /// The model.
    pub model: String,
}

/// Stores the model one role uses, replacing what was there.
///
/// The provider must exist and be enabled, and the model must be one it lists: a role is a choice
/// among the models this installation may use, and a typo would otherwise become a model the first
/// call fails to reach. The design's flow selects from the discovered list, and this is that rule
/// at the store rather than only in the form.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty provider or model, [`AerieError::NotFound`] when the
/// provider is not there, and [`AerieError::PolicyDenied`] when it is disabled or does not list the
/// model.
pub async fn set(pool: &AnyPool, role: Role, provider: &str, model: &str) -> Result<()> {
    set_for(pool, None, role, provider, model).await
}

/// Stores the model one role uses for an account, accepting both the account's providers and the
/// installation's.
///
/// # Errors
///
/// The same refusals as [`set`].
pub async fn set_for(
    pool: &AnyPool,
    owner: Option<&str>,
    role: Role,
    provider: &str,
    model: &str,
) -> Result<()> {
    let provider = provider.trim();
    let model = model.trim();
    if provider.is_empty() || model.is_empty() {
        return Err(AerieError::Invalid(
            "a role names a provider and a model".to_owned(),
        ));
    }
    let row = crate::providers::resolve(pool, owner, provider).await?;
    if !row.enabled {
        return Err(AerieError::PolicyDenied(format!(
            "the provider {provider:?} is disabled"
        )));
    }
    if !row.models.iter().any(|served| served == model) {
        return Err(AerieError::PolicyDenied(format!(
            "{provider:?} does not list the model {model:?}; fetch its models first"
        )));
    }
    sqlx::query(
        "INSERT INTO model_roles (role, provider, model, updated_at) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (role) DO UPDATE SET provider = $2, model = $3, updated_at = $4",
    )
    .bind(role.as_str())
    .bind(provider)
    .bind(model)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the model one role uses, or `None` when the person has not chosen one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn get(pool: &AnyPool, role: Role) -> Result<Option<Assignment>> {
    let row = sqlx::query("SELECT provider, model FROM model_roles WHERE role = $1")
        .bind(role.as_str())
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| Assignment {
        role,
        provider: row.get("provider"),
        model: row.get("model"),
    }))
}

/// Returns every role that has been chosen, in the order the surface draws them.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Assignment>> {
    let mut roles = Vec::new();
    for role in Role::ALL {
        if let Some(assignment) = get(pool, role).await? {
            roles.push(assignment);
        }
    }
    Ok(roles)
}

/// Forgets one role's choice.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn clear(pool: &AnyPool, role: Role) -> Result<bool> {
    let result = sqlx::query("DELETE FROM model_roles WHERE role = $1")
        .bind(role.as_str())
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_a_provider() -> crate::Store {
        let store = crate::Store::open_memory().await.unwrap();
        crate::providers::add(
            store.pool(),
            None,
            "local",
            crate::providers::Kind::OpenAICompatible,
            crate::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434/v1",
            "",
            &["small".to_owned(), "big".to_owned()],
        )
        .await
        .unwrap();
        store
    }

    #[tokio::test]
    async fn a_role_remembers_a_provider_and_a_model_and_can_be_cleared() {
        let store = store_with_a_provider().await;
        set(store.pool(), Role::Planner, "local", "big")
            .await
            .unwrap();
        set(store.pool(), Role::Worker, "local", "small")
            .await
            .unwrap();
        let roles = list(store.pool()).await.unwrap();
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].role, Role::Planner);
        assert_eq!(roles[0].model, "big");
        assert_eq!(roles[1].model, "small");
        assert!(clear(store.pool(), Role::Planner).await.unwrap());
        assert!(get(store.pool(), Role::Planner).await.unwrap().is_none());
        assert!(!clear(store.pool(), Role::Planner).await.unwrap());
        store.close().await;
    }

    #[tokio::test]
    async fn a_model_the_provider_does_not_list_is_refused() {
        let store = store_with_a_provider().await;
        let refused = set(store.pool(), Role::Utility, "local", "typo").await;
        assert!(refused.is_err(), "a model nobody serves is not a role");
        store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_provider_is_refused_and_a_missing_one_is_not_found() {
        let store = store_with_a_provider().await;
        crate::providers::set_enabled(store.pool(), None, "local", false)
            .await
            .unwrap();
        assert!(
            set(store.pool(), Role::Worker, "local", "small")
                .await
                .is_err()
        );
        assert!(
            set(store.pool(), Role::Worker, "elsewhere", "small")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[test]
    fn a_role_word_is_closed_and_read_without_case() {
        assert_eq!(Role::parse("PLANNER"), Some(Role::Planner));
        assert_eq!(Role::parse("utility"), Some(Role::Utility));
        assert_eq!(Role::parse("supervisor"), None);
    }
}
