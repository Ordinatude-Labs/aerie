//! What one chat turn routes to, and the credential it spends.
//!
//! The routing decision itself lives in [`aerie_store::routing`] and is a pure function over rows.
//! This module is the part that only the hub can do: turn the chosen provider identifier into a row,
//! open that row's sealed credential with the master key, and build the client [`Config`] the call
//! needs. It is separated from the listener so the whole answer — the endpoint, the model, and the
//! key — can be asserted without a provider, a network, or a request.
//!
//! # The key belongs to whoever pays
//!
//! A routed call spends the credential of the provider it chose, not the hub's configured one. That
//! is the point of routing across a team's shared providers (ADR 0019): the grant decides the
//! caller may spend it, and the router decides it is the cheapest. Opening the wrong key would be a
//! call charged to one person and made with another's credential.

use std::path::Path;

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use aerie_store::routing::{Choice, Limits};

/// The model name a request uses to ask for a route instead of a model.
pub const AUTO: &str = "auto";

/// One routed call: where it goes, as what, and with whose key.
pub struct Routed {
    /// The client configuration for the chosen provider and model.
    pub config: aerie_llm::Config,
    /// Why this provider and model.
    pub choice: Choice,
    /// The chosen provider's row, which the grant gate and the charge need.
    pub provider: aerie_store::providers::Provider,
}

impl std::fmt::Debug for Routed {
    /// Prints the choice and the endpoint. The key is never printed, not even redacted, because a
    /// debug line is copied into bug reports.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Routed")
            .field("provider", &self.provider.name)
            .field("model", &self.choice.model)
            .field("base_url", &self.config.base_url)
            .field("reason", &self.choice.reason.as_str())
            .finish_non_exhaustive()
    }
}

/// Chooses a provider for one call and builds the client configuration for it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when nothing the caller's grants admit can answer, naming
/// every candidate and why it was excluded. Returns [`AerieError::NotFound`] when the master key is
/// missing, [`AerieError::Crypto`] when the chosen credential cannot be opened, and
/// [`AerieError::Config`] when the chosen endpoint is not one a key may be sent to.
pub async fn choose(
    pool: &AnyPool,
    data_dir: &Path,
    user_id: &str,
    purpose: aerie_store::grants::Purpose,
    day: &str,
    limits: &Limits,
) -> Result<Routed> {
    let admitted = aerie_store::routing::admitted(pool, user_id, purpose, day).await?;
    let choice =
        match aerie_store::routing::choose(&admitted.candidates, limits, &admitted.disabled) {
            Ok(choice) => choice,
            // The refusals that never became candidates are part of the answer: a caller whose every
            // model was refused by the grant gate needs those sentences, not "no model".
            Err(error) if admitted.refused.is_empty() => return Err(error),
            Err(error) => {
                return Err(AerieError::PolicyDenied(format!(
                    "{}; {}",
                    error.message(),
                    admitted.refused.join("; ")
                )));
            }
        };
    let provider = aerie_store::providers::by_id(pool, &choice.provider_id).await?;
    let sealed = aerie_store::providers::sealed_credential_of(pool, &provider.id).await?;
    let key = match sealed {
        Some(sealed) => crate::cli::open_master(data_dir)?
            .open(&sealed)?
            .expose()
            .to_owned(),
        // A loopback server needs no credential, and the row that has none is the ordinary case for
        // one. The client sends an empty bearer token and the provider ignores it.
        None => String::new(),
    };
    let config = aerie_llm::Config {
        base_url: provider.base_url.clone(),
        api_key: aerie_llm::SecretKey::new(key),
        model: choice.model.clone(),
    };
    config.validate()?;
    Ok(Routed {
        config,
        choice,
        provider,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    /// A store with an owner, a priced remote provider, and a free local one.
    async fn fixture() -> (tempfile::TempDir, Store, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
                .await
                .unwrap();
        let user = owner.user_id.to_string();
        aerie_store::secret_store::MasterKey::from_bytes([31u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([31u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        for (name, base_url, model) in [
            ("cloud", "https://api.example/v1", "big"),
            ("laptop", "http://127.0.0.1:11434", "llama"),
        ] {
            aerie_store::providers::add(
                store.pool(),
                Some(&user),
                name,
                aerie_store::providers::Kind::OpenAICompatible,
                base_url,
                &sealer.seal(&format!("key-for-{name}")).unwrap(),
                &[model.to_owned()],
            )
            .await
            .unwrap();
        }
        let cloud = aerie_store::providers::resolve(store.pool(), Some(&user), "cloud")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &cloud.id,
            "big",
            aerie_store::prices::Price {
                input_micros_per_million: 10_000_000,
                output_micros_per_million: 10_000_000,
                discount_percent: 0,
            },
        )
        .await
        .unwrap();
        (dir, store, user)
    }

    #[tokio::test]
    async fn a_route_builds_the_chosen_providers_endpoint_model_and_own_key() {
        let (dir, store, user) = fixture().await;
        let routed = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &aerie_store::routing::limits_for("which model should answer this?"),
        )
        .await
        .unwrap();
        // The local provider is free, so it wins, and the key is the one sealed in *its* row: a
        // call made with the other provider's credential would be charged to the wrong account.
        assert_eq!(routed.provider.name, "laptop");
        assert_eq!(routed.config.model, "llama");
        assert_eq!(routed.config.base_url, "http://127.0.0.1:11434");
        assert_eq!(routed.config.api_key.expose(), "key-for-laptop");
        assert_eq!(routed.choice.reason.as_str(), "cheapest");
        store.close().await;
    }

    #[tokio::test]
    async fn a_route_with_nothing_to_choose_names_what_it_excluded() {
        let (dir, store, user) = fixture().await;
        for name in ["cloud", "laptop"] {
            aerie_store::providers::set_enabled(store.pool(), Some(&user), name, false)
                .await
                .unwrap();
        }
        let refused = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &aerie_store::routing::limits_for("anything"),
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("no model provider"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_route_without_a_master_key_refuses_rather_than_calling_with_no_credential() {
        let (dir, store, user) = fixture().await;
        std::fs::remove_file(dir.path().join("master.key")).unwrap();
        let refused = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &aerie_store::routing::limits_for("anything"),
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("master key"),
            "{}",
            refused.message()
        );
        store.close().await;
    }
}
