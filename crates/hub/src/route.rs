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

/// How many keys one routed call may try before it reports the last provider failure.
pub const MAX_KEY_ATTEMPTS: usize = 3;

/// How long a key that answered 401, 403, or 429 stays out of the pool when the status is unknown.
pub const KEY_QUARANTINE_SECS: i64 = 900;

/// The quarantine a refusal earns: an hour for a credential the provider refuses, five minutes for a
/// pace problem, and the default when the sentence names no status.
#[must_use]
pub fn quarantine_seconds(reason: &str) -> i64 {
    if reason.contains("429") {
        300
    } else if reason.contains("401") || reason.contains("403") {
        3_600
    } else {
        KEY_QUARANTINE_SECS
    }
}

/// Returns true when a provider refused the **key** rather than the request.
///
/// A key that is unknown, revoked, or out of quota is the pool's question: another key of the same
/// provider may answer. Every other failure — a malformed body, a model the provider does not serve,
/// an unreachable host — is the caller's, and moving to a second key would only spend it on the same
/// refusal. The statuses are the ones a provider uses for this: 401, 403, and 429.
#[must_use]
pub fn key_refused(error: &AerieError) -> bool {
    aerie_llm::http_status(error).is_some_and(|status| matches!(status, 401 | 403 | 429))
}

/// Takes a key that refused a call out of the pool and leaves it out of the next selection.
///
/// The store quarantine is what a later call sees, and the skip list is what the **current** call
/// sees: the row it just wrote may not be visible to a selection that began a microsecond later. A
/// failed write is a warning rather than the caller's error, because the skip list still moves the
/// call on and the provider's own sentence is what the person should read if every key fails.
///
/// `reason` is one sentence about the refusal; a caller with the provider's error passes its message
/// and a caller with only an HTTP status names the status.
pub async fn retire_key(pool: &AnyPool, key_id: &str, reason: &str, skip: &mut Vec<String>) {
    let seconds = quarantine_seconds(reason);
    let reason = format!("quarantined after {reason}");
    if let Err(store_error) =
        aerie_store::provider_keys::quarantine(pool, key_id, seconds, &reason).await
    {
        tracing::warn!(%store_error, "cannot quarantine a provider key");
    } else {
        let _ = aerie_store::append_audit(
            pool,
            None,
            None,
            "provider.key.auto_quarantine",
            &serde_json::json!({"key_id": key_id, "seconds": seconds}),
        )
        .await;
    }
    skip.push(key_id.to_owned());
}

/// One routed call: where it goes, as what, and with whose key.
pub struct Routed {
    /// The client configuration for the chosen provider and model.
    pub config: aerie_llm::Config,
    /// Why this provider and model.
    pub choice: Choice,
    /// The chosen provider's row, which the grant gate and the charge need.
    pub provider: aerie_store::providers::Provider,
    /// The pool key that made the call, when the provider has a pool. `None` means the provider's
    /// own credential was used.
    pub key_id: Option<String>,
    /// The reserved rolling-minute slot that this call will complete, when a pool key was used.
    pub call_id: Option<String>,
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
    choose_pinned(pool, data_dir, user_id, purpose, day, limits, None, &[]).await
}

/// Turns a model name into the pin the router takes.
///
/// A pin is a `(provider, model)` pair, because a model name alone is not unique across providers.
/// A window offers model names — that is what a person thinks in — so the provider is looked up
/// here: the first enabled provider in name order that serves it. Two providers serving one model
/// name are two rows a person can see in Settings, and picking the same one every time is the only
/// answer that does not make the picker a coin toss.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when no enabled provider serves the model, naming what is
/// stored, because "no model" is not something a person can act on.
pub async fn pin_for_model(pool: &AnyPool, model: &str) -> Result<aerie_store::model_fit::Pin> {
    let providers = aerie_store::providers::all(pool).await?;
    // A model two providers serve is answered by the one this installation chose, and only then by
    // name order: the choice is the person's (ADR 0042), and a picker that quietly used the other
    // provider sent the message to whichever row happened to sort first.
    let chosen = aerie_store::providers::active(pool)
        .await?
        .map(|provider| provider.name);
    let mut candidates: Vec<&aerie_store::providers::Provider> = providers
        .iter()
        .filter(|provider| provider.enabled && provider.models.iter().any(|served| served == model))
        .collect();
    candidates.sort_by_key(|provider| Some(&provider.name) != chosen.as_ref());
    if let Some(provider) = candidates.first() {
        return Ok(aerie_store::model_fit::Pin {
            provider: provider.name.clone(),
            model: model.to_owned(),
        });
    }
    let mut served: Vec<String> = Vec::new();
    for provider in &providers {
        if !provider.enabled {
            continue;
        }
        served.extend(provider.models.iter().cloned());
    }
    served.sort();
    let known = if served.is_empty() {
        "no provider is enabled".to_owned()
    } else {
        format!("this hub serves {}", served.join(", "))
    };
    Err(AerieError::PolicyDenied(format!(
        "no enabled provider serves {model:?}; {known}"
    )))
}

/// Chooses a provider, with a model the caller named for this call.
///
/// [`choose`] applies the pin the installation or the account stored. A model chosen in the window
/// for **one message** is not that: it is a person at the machine saying "answer with this one", and
/// it must not be written down or remembered. So it is applied after the policy and over it, and the
/// rest of the rules still run — a model the grants do not admit, or that the residency requirement
/// excludes, is refused with the reason rather than answered because somebody picked it.
///
/// # Errors
///
/// The same refusals as [`choose`], plus the pin's own: a model no provider serves is refused with
/// the list of what is admissible.
#[allow(clippy::too_many_arguments)]
pub async fn choose_pinned(
    pool: &AnyPool,
    data_dir: &Path,
    user_id: &str,
    purpose: aerie_store::grants::Purpose,
    day: &str,
    limits: &Limits,
    pin: Option<&str>,
    skip_keys: &[String],
) -> Result<Routed> {
    // The installation's policy and the caller's pin, which are the difference between a route
    // the product makes and a route a flag describes.
    let mut limits = limits.clone();
    aerie_store::routing::apply_policy(pool, user_id, None, &mut limits).await?;
    if let Some(model) = pin.map(str::trim).filter(|model| !model.is_empty()) {
        limits.pin = Some(pin_for_model(pool, model).await?);
    }
    let limits = &limits;
    let admitted = aerie_store::routing::admitted(pool, user_id, purpose, day).await?;
    // A provider whose pool is exhausted is asked about again with it left out, so the next provider
    // can answer. A pin is not switched: the person named that model, and answering with another one
    // under the name they chose is not a saving, it is a different call.
    let mut provider_skip: Vec<String> = Vec::new();
    let mut exhausted: Vec<String> = Vec::new();
    let (choice, provider, sealed, key_id, call_id) = loop {
        let mut disabled = admitted.disabled.clone();
        disabled.extend(provider_skip.iter().cloned());
        let remaining = admitted
            .candidates
            .iter()
            .any(|candidate| !disabled.contains(&candidate.provider_id));
        if !remaining && !exhausted.is_empty() {
            return Err(AerieError::PolicyDenied(format!(
                "every key on {} is quarantined or over its cap; lift a quarantine or add a key",
                exhausted.join(", ")
            )));
        }
        let choice = match aerie_store::routing::choose(&admitted.candidates, limits, &disabled) {
            Ok(choice) => choice,
            // The refusals that never became candidates are part of the answer: a caller whose
            // every model was refused by the grant gate needs those sentences, not "no model".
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
        // A provider with no key rows uses its own credential, which is what every installation had
        // before a pool existed. A provider with rows uses a healthy one; when every key is skipped,
        // quarantined, at its rate, or over its cap, the next provider is asked.
        let keys = aerie_store::provider_keys::list(pool, &provider.id).await?;
        if keys.is_empty() {
            break (
                choice,
                provider.clone(),
                aerie_store::providers::sealed_credential_of(pool, &provider.id).await?,
                None,
                None,
            );
        }
        match aerie_store::provider_keys::reserve(
            pool,
            &provider.id,
            day,
            aerie_core::now_unix(),
            skip_keys,
        )
        .await?
        {
            Some(reserved) => {
                break (
                    choice,
                    provider.clone(),
                    Some(
                        aerie_store::provider_keys::sealed_credential(pool, &reserved.key.id)
                            .await?,
                    ),
                    Some(reserved.key.id),
                    Some(reserved.call_id),
                );
            }
            None if limits.pin.is_some() => {
                return Err(AerieError::PolicyDenied(format!(
                    "every key on {} is quarantined, at its rate, or over its cap; lift a \
                     quarantine or add a key",
                    provider.name
                )));
            }
            None => {
                exhausted.push(provider.name.clone());
                provider_skip.push(provider.id.clone());
            }
        }
    };
    let key = match sealed {
        // The method that holds this installation's key, not the file it may have: an installation
        // created with the platform credential store has no `master.key`, and a route that looked
        // only for one refused every message on every such machine (ADR 0033).
        Some(sealed) => crate::secrets::sealer_for(pool, data_dir)
            .await?
            .open(&sealed)?
            .expose()
            .to_owned(),
        // A loopback server needs no credential, and the row that has none is the ordinary case for
        // one. The client sends an empty bearer token and the provider ignores it.
        None => String::new(),
    };
    let headers = crate::secrets::open_headers(pool, data_dir, &provider.id).await?;
    let config = aerie_llm::Config {
        base_url: provider.base_url.clone(),
        api_key: aerie_llm::SecretKey::new(key),
        model: choice.model.clone(),
        reasoning_effort: crate::reasoning::resolve(pool, &provider.id, &choice.model, None, false)
            .await?,
        reasoning_dialect: crate::provider_config::client_dialect(provider.reasoning),
        tools: Vec::new(),
        headers,
    };
    config.validate()?;
    Ok(Routed {
        config,
        choice,
        provider,
        key_id,
        call_id,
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
                aerie_store::providers::ReasoningDialect::OpenAi,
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
            aerie_store::prices::Price::per_million(10_000_000, 10_000_000),
        )
        .await
        .unwrap();
        (dir, store, user)
    }

    #[tokio::test]
    async fn a_model_two_providers_serve_is_answered_by_the_one_that_was_chosen() {
        // A pin is a model name, and a name is not unique across providers. `ORDER BY name` decided
        // it, which quietly sent a picked model to a provider the person had not chosen (ADR 0042).
        let (_dir, store, _user) = fixture().await;
        // The installation's providers, because the installation's choice names one of those: a
        // person's own provider is theirs, and the hub does not choose between them.
        for name in ["aaa-other", "zzz-chosen"] {
            aerie_store::providers::add(
                store.pool(),
                None,
                name,
                aerie_store::providers::Kind::OpenAICompatible,
                aerie_store::providers::ReasoningDialect::OpenAi,
                "https://api.example/v1",
                "sealed",
                &["shared".to_owned()],
            )
            .await
            .unwrap();
        }
        let first = pin_for_model(store.pool(), "shared").await.unwrap();
        assert_eq!(first.provider, "aaa-other", "name order is the fallback");

        aerie_store::settings::set_provider(store.pool(), "zzz-chosen")
            .await
            .unwrap();
        let chosen = pin_for_model(store.pool(), "shared").await.unwrap();
        assert_eq!(
            chosen.provider, "zzz-chosen",
            "the installation's choice answers a model two providers serve"
        );
        store.close().await;
    }

    #[test]
    fn only_a_key_refusal_is_the_pools_question() {
        for status in [401, 403, 429] {
            assert!(
                key_refused(&AerieError::Config(format!(
                    "the provider returned HTTP {status}: refused"
                ))),
                "{status} is the key's refusal"
            );
        }
        // A request the provider dislikes is not fixed by spending another key on it.
        assert!(!key_refused(&AerieError::Config(
            "the provider returned HTTP 400: bad body".to_owned()
        )));
        assert!(!key_refused(&AerieError::Config(
            "the provider returned HTTP 500: broken".to_owned()
        )));
        assert!(!key_refused(&AerieError::Config(
            "no master key is available".to_owned()
        )));
    }

    #[tokio::test]
    async fn a_retired_key_is_quarantined_and_left_out_of_the_next_selection() {
        let (_dir, store, user) = fixture().await;
        let laptop = aerie_store::providers::resolve(store.pool(), Some(&user), "laptop")
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([31u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        let key = aerie_store::provider_keys::add(
            store.pool(),
            &laptop.id,
            "one",
            &sealer.seal("first-pool-key").unwrap(),
            0,
            0,
        )
        .await
        .unwrap();
        let error = AerieError::Config("the provider returned HTTP 429: slow down".to_owned());
        let mut skip = Vec::new();
        retire_key(store.pool(), &key.id, error.message(), &mut skip).await;
        assert_eq!(skip, vec![key.id.clone()]);
        let row = aerie_store::provider_keys::list(store.pool(), &laptop.id)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id == key.id)
            .unwrap();
        assert!(
            row.quarantined_until
                .is_some_and(|until| until > aerie_core::now_unix()),
            "the retry's key is out of the pool for later calls too"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_chat_route_omits_the_level_and_the_record_clamps_a_requested_one() {
        let (dir, store, user) = fixture().await;
        let laptop = aerie_store::providers::resolve(store.pool(), Some(&user), "laptop")
            .await
            .unwrap();
        aerie_store::provider_model_reasoning::put(
            store.pool(),
            &aerie_store::provider_model_reasoning::NewRecord {
                provider_id: laptop.id.clone(),
                model: "llama".to_owned(),
                levels: vec![
                    aerie_store::provider_model_reasoning::Level::Low,
                    aerie_store::provider_model_reasoning::Level::High,
                ],
                default_level: aerie_store::provider_model_reasoning::Level::Low,
                mandatory: false,
                tool_levels: None,
                source: aerie_store::provider_model_reasoning::Source::Operator,
            },
        )
        .await
        .unwrap();
        let routed = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
        )
        .await
        .unwrap();
        assert_eq!(routed.provider.name, "laptop");
        assert_eq!(
            routed.config.reasoning_effort.as_deref(),
            None,
            "the chat path sent a reasoning key when nothing asked for a level"
        );
        // The record is still consulted when a caller names a level: high passes and xhigh clamps
        // to the highest level the record supports.
        assert_eq!(
            crate::reasoning::resolve(store.pool(), &laptop.id, "llama", Some("high"), false)
                .await
                .unwrap()
                .as_deref(),
            Some("high"),
            "the record did not pass a supported level"
        );
        assert_eq!(
            crate::reasoning::resolve(store.pool(), &laptop.id, "llama", Some("xhigh"), false)
                .await
                .unwrap()
                .as_deref(),
            Some("high"),
            "the record did not clamp a level above the top"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_pool_key_is_chosen_and_an_exhausted_pool_is_refused() {
        let (dir, store, user) = fixture().await;
        let laptop = aerie_store::providers::resolve(store.pool(), Some(&user), "laptop")
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([31u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        for (label, secret) in [("one", "first-pool-key"), ("two", "second-pool-key")] {
            aerie_store::provider_keys::add(
                store.pool(),
                &laptop.id,
                label,
                &sealer.seal(secret).unwrap(),
                0,
                0,
            )
            .await
            .unwrap();
        }
        let routed = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
        )
        .await
        .unwrap();
        assert_eq!(routed.provider.name, "laptop", "the free one still wins");
        assert!(
            routed.key_id.is_some(),
            "a pool key made the call, not the provider's own credential"
        );
        assert!(
            matches!(
                routed.config.api_key.expose(),
                "first-pool-key" | "second-pool-key"
            ),
            "the key is one the pool holds"
        );

        // A key the caller has already tried is skipped, which is the half of failover the route
        // owns: the quarantine and the retry are the caller's.
        let keys = aerie_store::provider_keys::list(store.pool(), &laptop.id)
            .await
            .unwrap();
        let skip = vec![keys[0].id.clone()];
        let second = choose_pinned(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
            None,
            &skip,
        )
        .await
        .unwrap();
        assert_eq!(second.key_id.as_deref(), Some(keys[1].id.as_str()));
        assert_eq!(second.config.api_key.expose(), "second-pool-key");

        // Every key quarantined on every provider is a refusal, not a quiet fall to a provider's own
        // credential.
        for key in aerie_store::provider_keys::list(store.pool(), &laptop.id)
            .await
            .unwrap()
        {
            aerie_store::provider_keys::quarantine(store.pool(), &key.id, 3_600, "401")
                .await
                .unwrap();
        }
        let cloud = aerie_store::providers::resolve(store.pool(), Some(&user), "cloud")
            .await
            .unwrap();
        let cloud_key = aerie_store::provider_keys::add(
            store.pool(),
            &cloud.id,
            "cloud-one",
            &sealer.seal("cloud-pool-key").unwrap(),
            0,
            0,
        )
        .await
        .unwrap();
        aerie_store::provider_keys::quarantine(store.pool(), &cloud_key.id, 3_600, "401")
            .await
            .unwrap();
        let refused = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
        )
        .await;
        let message = match refused {
            Ok(routed) => panic!(
                "an exhausted pool on every provider was routed to {}",
                routed.provider.name
            ),
            Err(error) => error.message().to_owned(),
        };
        assert!(message.contains("every key on"), "{message}");
        assert!(
            message.contains("laptop") && message.contains("cloud"),
            "{message}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_provider_whose_pool_is_exhausted_gives_way_to_the_next() {
        let (dir, store, user) = fixture().await;
        let laptop = aerie_store::providers::resolve(store.pool(), Some(&user), "laptop")
            .await
            .unwrap();
        let master = aerie_store::secret_store::MasterKey::from_bytes([31u8; 32]);
        let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
        for (label, secret) in [("one", "first-pool-key"), ("two", "second-pool-key")] {
            let key = aerie_store::provider_keys::add(
                store.pool(),
                &laptop.id,
                label,
                &sealer.seal(secret).unwrap(),
                0,
                0,
            )
            .await
            .unwrap();
            aerie_store::provider_keys::quarantine(store.pool(), &key.id, 3_600, "401")
                .await
                .unwrap();
        }
        // The free provider's whole pool is out, so the paid one answers with its own credential
        // rather than the route refusing while a provider is right there.
        let switched = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
        )
        .await
        .unwrap();
        assert_eq!(switched.provider.name, "cloud");
        assert_eq!(switched.config.model, "big");
        assert!(
            switched.key_id.is_none(),
            "the next provider's own credential, not the retired key"
        );

        // A pin is not switched: the person named that model, and another model under that name is
        // not the call they asked for.
        let cloud = aerie_store::providers::resolve(store.pool(), Some(&user), "cloud")
            .await
            .unwrap();
        let cloud_key = aerie_store::provider_keys::add(
            store.pool(),
            &cloud.id,
            "cloud-one",
            &sealer.seal("cloud-pool-key").unwrap(),
            0,
            0,
        )
        .await
        .unwrap();
        aerie_store::provider_keys::quarantine(store.pool(), &cloud_key.id, 3_600, "401")
            .await
            .unwrap();
        let pinned = choose_pinned(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-11",
            &aerie_store::routing::limits_for("which model should answer this?"),
            Some("big"),
            &[],
        )
        .await;
        let message = match pinned {
            Ok(routed) => panic!(
                "a pinned model with an exhausted pool fell to {}",
                routed.provider.name
            ),
            Err(error) => error.message().to_owned(),
        };
        assert!(
            message.contains("cloud"),
            "the pinned provider is named: {message}"
        );
        store.close().await;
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
    async fn the_chat_route_obeys_the_installation_policy_and_the_scope_pin() {
        // The defect this pins: `provider route` obeyed the pin, the residency requirement, and the
        // capability filter, and the chat path built its own limits and obeyed none of them, so a
        // policy set with a command was true of the command and not of the product.
        let (dir, store, user) = fixture().await;
        let general = aerie_store::grants::Purpose::General;
        let limits = aerie_store::routing::limits_for("which model answers this?");
        let unpinned = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap();
        assert_eq!(
            unpinned.provider.name, "laptop",
            "the free provider wins by default"
        );

        // A pin on the priced provider is read by the route, not passed in.
        aerie_store::model_fit::set_pin(
            store.pool(),
            aerie_store::model_fit::Scope::User,
            &user,
            "cloud",
            "big",
        )
        .await
        .unwrap();
        let pinned = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap();
        assert_eq!(pinned.provider.name, "cloud");
        assert_eq!(pinned.choice.reason.as_str(), "pinned");

        // A capability the local model does not claim moves the route back, and one nothing claims
        // refuses with the reason.
        aerie_store::model_fit::set_traits(
            store.pool(),
            &pinned.provider.id,
            "big",
            &aerie_store::model_fit::Traits {
                capabilities: vec!["tools".to_owned()],
                quality: 8,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        aerie_store::settings::set_requirement(
            store.pool(),
            &aerie_store::settings::RequirementPolicy {
                capabilities: vec!["tools".to_owned()],
                ..aeriestore_policy()
            },
        )
        .await
        .unwrap();
        // With the pin cleared, the requirement still excludes the local model.
        aerie_store::model_fit::clear_pin(store.pool(), aerie_store::model_fit::Scope::User, &user)
            .await
            .unwrap();
        let required = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap();
        assert_eq!(required.provider.name, "cloud");

        // A residency requirement the providers do not meet refuses, and says which.
        aerie_store::settings::set_requirement(
            store.pool(),
            &aerie_store::settings::RequirementPolicy {
                region: Some("eu".to_owned()),
                ..aeriestore_policy()
            },
        )
        .await
        .unwrap();
        let refused = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("no residency record"),
            "{}",
            refused.message()
        );

        // A stored latency ceiling excludes a model with no recorded class (which is standard),
        // and a caller's looser ceiling cannot widen the stored policy.
        aerie_store::settings::set_requirement(store.pool(), &aeriestore_policy())
            .await
            .unwrap();
        let limited = aerie_store::settings::RequirementPolicy {
            max_latency: Some(aerie_store::model_fit::Latency::Fast),
            ..aeriestore_policy()
        };
        aerie_store::settings::set_requirement(store.pool(), &limited)
            .await
            .unwrap();
        let denied = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap_err();
        assert!(
            denied.message().contains("slower than fast"),
            "{}",
            denied.message()
        );
        let mut looser = limits.clone();
        looser.max_latency = Some(aerie_store::model_fit::Latency::Standard);
        let still_denied = choose(
            store.pool(),
            dir.path(),
            &user,
            general,
            "2026-11-07",
            &looser,
        )
        .await
        .unwrap_err();
        assert!(
            still_denied.message().contains("slower than fast"),
            "{}",
            still_denied.message()
        );
        store.close().await;
    }

    /// An empty policy, so a test names only the fields it is about.
    fn aeriestore_policy() -> aerie_store::settings::RequirementPolicy {
        aerie_store::settings::RequirementPolicy::default()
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

    #[tokio::test]
    async fn a_model_named_for_one_call_wins_and_is_not_remembered() {
        // The window's picker: a person says "answer with this one". It is a pin for the call and
        // not a stored preference, so the next call without one is cheapest again.
        let (dir, store, user) = fixture().await;
        let limits = aerie_store::routing::limits_for("which model should answer this?");
        let chosen = choose_pinned(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &limits,
            Some("big"),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(chosen.config.model, "big");
        assert_eq!(chosen.provider.name, "cloud");
        assert_eq!(
            chosen.choice.reason.as_str(),
            "pinned",
            "a chosen model is not a price comparison"
        );

        let next = choose(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &limits,
        )
        .await
        .unwrap();
        assert_eq!(
            next.config.model, "llama",
            "the choice was remembered when it should have lasted one call"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_model_no_provider_serves_is_refused_with_what_is_served() {
        let (dir, store, user) = fixture().await;
        let refused = choose_pinned(
            store.pool(),
            dir.path(),
            &user,
            aerie_store::grants::Purpose::General,
            "2026-11-07",
            &aerie_store::routing::limits_for("hello"),
            Some("gpt-9"),
            &[],
        )
        .await;
        let message = match refused {
            Err(error) => error.message().to_owned(),
            Ok(routed) => panic!(
                "{} answered for a model nobody serves",
                routed.provider.name
            ),
        };
        assert!(message.contains("gpt-9"), "{message}");
        assert!(
            message.contains("big"),
            "the sentence names what is served: {message}"
        );
        assert!(message.contains("llama"), "{message}");
        store.close().await;
    }
}
