//! The first run: the owner account and the one provider the hub answers with.
//!
//! A hub with no owner serves nothing. Until now the two commands that make it useful were
//! `aerie-hub store init --owner … --password-stdin` and a set of environment variables for the
//! model endpoint, which is three facts a person has to find in the documentation and type in the
//! right order. This module is the alternative: the hub prints one token where it is started, and a
//! page at `/setup` takes the owner, the endpoint, the model, and the key.
//!
//! # Why a token and not just a first-run page
//!
//! The page is reachable before the hub has any account, so it cannot be protected by a key that
//! does not exist yet. Two people can reach a hub on its first start: whoever can open the port.
//! The token narrows that to whoever can read the hub's own terminal — the same person who runs
//! `aerie-hub serve`. It is single use, it lives [`setup_tokens::TTL_SECS`], and it is only issued
//! while no owner exists, so a hub that has been set up does not print one at all
//! ([ADR 0022]).
//!
//! # What it writes
//!
//! The owner account and workspace through [`aerie_store::bootstrap_owner_without_password`] when
//! the first run carries no password (the desktop path), or [`aerie_store::bootstrap_owner`] when a
//! client sends one, and the installation's model provider — the row with no owner — through
//! [`aerie_store::providers::add`]. The credential
//! is sealed with this hub's master key, which is the key the chat path opens it with. A first run
//! that leaves the provider out is allowed: a hub that serves only the interface and the webhooks
//! is a real deployment, and every model request then says so.
//!
//! [ADR 0022]: ../docs/decisions/0022-first-run-setup.md

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};
use sqlx::AnyPool;

/// The header that carries the first-run token.
pub const TOKEN_HEADER: &str = "x-aerie-setup-token";

/// The path of the first-run route.
pub const PATH: &str = "/setup";

/// What a reader of the first-run route learns.
///
/// `Deserialize` as well as `Serialize`: the window that runs the hub in its own process asks this
/// route for the same answer a remote client gets, instead of opening a second handle on the store.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// True while the hub has no owner and the wizard is the way in.
    pub needs_setup: bool,
    /// True when the hub has an owner, in which case the route is closed.
    pub has_owner: bool,
    /// True when an installation provider exists, so the wizard can say the hub answers.
    pub has_provider: bool,
    /// What the installation calls itself, so a window can introduce it by name.
    pub name: String,
    /// The usage profiles the first run may offer, in the order it offers them.
    ///
    /// An administrator can hide one from the wizard; this is the list that is left. The list is
    /// empty on an installation whose owner is already written, where the wizard is closed anyway.
    #[serde(default)]
    pub profiles: Vec<String>,
}

/// Returns what the first-run route should say.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn status(pool: &AnyPool) -> Result<Status> {
    let owner: Option<String> =
        sqlx::query_scalar("SELECT id FROM users WHERE role = 'owner' AND disabled = 0 LIMIT 1")
            .fetch_optional(pool)
            .await?;
    let has_owner = owner.is_some();
    let provider: Option<String> =
        sqlx::query_scalar("SELECT id FROM model_providers WHERE owner_user_id IS NULL LIMIT 1")
            .fetch_optional(pool)
            .await?;
    Ok(Status {
        needs_setup: !has_owner,
        has_owner,
        has_provider: provider.is_some(),
        name: aerie_store::settings::app_name(pool).await?,
        profiles: aerie_store::profiles::offered(pool)
            .await?
            .into_iter()
            .map(str::to_owned)
            .collect(),
    })
}

/// What the wizard asks for.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FirstRun {
    /// The owner account name.
    pub owner: String,
    /// The owner's password, or empty for a passwordless owner (the desktop first run).
    pub password: String,
    /// The workspace name, or empty for the default.
    pub workspace: String,
    /// What the installation calls itself, or empty for [`NAME_DEFAULT`].
    pub name: String,
    /// The model endpoint, when the hub should answer model requests.
    pub provider: Option<Provider>,
    /// The answer to "How do you work?" — `solo`, `small_team`, `release_squad`, or `custom` — or
    /// empty for [`aerie_store::profiles::SOLO`].
    ///
    /// It is the first run's answer and nothing else: a named profile creates the bots it names and
    /// sets the toggles, and Settings changes it afterwards through `/profile`.
    pub profile: String,
    /// The domain pack the person chose for "what kind of work do you do most?", as a built-in id,
    /// or empty for Generic.
    ///
    /// It is a choice about which content is installed, not a second policy: the pack is installed,
    /// approved, and enabled as the wizard's answer, and it grants nothing (a pack is data).
    pub pack: String,
}

/// The name an installation uses when the first run does not choose one.
pub const NAME_DEFAULT: &str = aerie_store::settings::DEFAULT_APP_NAME;

/// The installation's model provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provider {
    /// The name a request may select.
    pub name: String,
    /// `openai-compatible`, `ollama`, or `neuralwatt`.
    pub kind: String,
    /// `openai`, `openrouter`, or `omitted`: the shape this endpoint reads the reasoning effort in.
    pub reasoning: String,
    /// The base URL.
    pub base_url: String,
    /// The models it may serve.
    pub models: Vec<String>,
    /// The key, which is sealed before the row is written.
    pub api_key: String,
}

/// Completes the first run: the owner, the workspace, and the installation provider.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the hub already has an owner, which is the rule that
/// makes this route one page in a hub's life rather than a second way in, and
/// [`AerieError::Invalid`] when the account or the provider is not one the store accepts.
pub async fn complete(pool: &AnyPool, data_dir: &std::path::Path, run: &FirstRun) -> Result<()> {
    check(run)?;
    if status(pool).await?.has_owner {
        return Err(AerieError::PolicyDenied(
            "this hub already has an owner; the first-run page is closed".to_owned(),
        ));
    }
    // A hidden profile is not an answer the wizard may submit, even if a stale page still draws
    // it. Custom is always offered, so the refusal names a real alternative.
    let chosen = if run.profile.trim().is_empty() {
        aerie_store::profiles::SOLO
    } else {
        run.profile.trim()
    };
    let chosen = aerie_store::profiles::parse(chosen)?;
    if !aerie_store::profiles::offered(pool)
        .await?
        .contains(&chosen)
    {
        return Err(AerieError::Invalid(format!(
            "the first run does not offer the profile {chosen:?}; choose one this installation \
             offers, or Custom to set each surface yourself"
        )));
    }
    let workspace = if run.workspace.trim().is_empty() {
        "Default"
    } else {
        run.workspace.trim()
    };
    // Every refusal that can happen without writing is checked first. A first run that created the
    // owner and then refused the endpoint would be a hub that is set up with no provider and no way
    // back into this page, which is the shape of defect that makes a control useless.
    let parsed = match &run.provider {
        Some(provider) => {
            let kind = parse_kind(&provider.kind)?;
            let reasoning = parse_reasoning(&provider.reasoning)?;
            // The base is stored in one shape: what a client appends to, not the URL a provider's
            // documentation shows for a single request.
            aerie_store::providers::validate(
                &provider.name,
                &aerie_store::providers::clean_base_url(&provider.base_url),
                &provider.models,
            )?;
            Some((kind, reasoning))
        }
        None => None,
    };
    if run.password.is_empty() {
        aerie_store::bootstrap_owner_without_password(pool, run.owner.trim(), workspace).await?;
    } else {
        aerie_store::bootstrap_owner(pool, run.owner.trim(), &run.password, workspace).await?;
    }
    let owner = aerie_store::bootstrap::current_owner(pool).await?;
    // The name is the installation's, not the owner's, so it is stored before the provider: a hub
    // with no provider still introduces itself by name.
    let name = if run.name.trim().is_empty() {
        NAME_DEFAULT
    } else {
        run.name.trim()
    };
    aerie_store::settings::set_app_name(pool, name).await?;
    // The answer to "How do you work?" is applied before the provider, because a hub with no model
    // endpoint still has a profile, and the bots a profile names are rows a person can see and edit
    // whatever answers them.
    let profile = if run.profile.trim().is_empty() {
        aerie_store::profiles::SOLO
    } else {
        run.profile.trim()
    };
    aerie_store::profiles::apply(pool, profile).await?;
    // The pack the person chose at "what kind of work do you do most?" is installed, approved by
    // that person's answer, and enabled. It grants nothing: a pack is data, and installing one is
    // the proposal the answer accepted.
    let pack = if run.pack.trim().is_empty() {
        crate::packs::GENERIC
    } else {
        run.pack.trim()
    };
    let installed = crate::packs::install_built_in(pool, pack).await?;
    let approved =
        aerie_store::packs::approve(pool, &installed.id, &owner.user_id.to_string()).await?;
    aerie_store::packs::set_enabled(pool, &approved.id, true).await?;
    let Some(provider) = &run.provider else {
        // A hub with no model provider is a real deployment: it serves the interface, the agents,
        // and the webhooks, and every model request says that it has none.
        return Ok(());
    };
    // `check` refused above if a provider was present and unparseable, and the value is the one
    // that check produced, so the absence here cannot be a missing kind.
    let Some((kind, reasoning)) = parsed else {
        return Err(AerieError::Invalid(
            "a provider was validated and then lost".to_owned(),
        ));
    };
    let sealed = if provider.api_key.trim().is_empty() {
        String::new()
    } else {
        // The key may be in a file or in the platform store; the sealer is what knows which
        // (ADR 0033).
        crate::secrets::sealer_for(pool, data_dir)
            .await?
            .seal(&provider.api_key)?
    };
    aerie_store::providers::add(
        pool,
        None,
        &provider.name,
        kind,
        reasoning,
        &aerie_store::providers::clean_base_url(&provider.base_url),
        &sealed,
        &provider.models,
    )
    .await?;
    // The provider a first run names is the choice this installation made, so it is the one that
    // answers from now on rather than whichever name sorts first.
    aerie_store::settings::set_provider(pool, &provider.name).await?;
    Ok(())
}

/// Checks every part of a first run that does not need a write.
///
/// The route runs this before it spends the token, so a mistyped endpoint costs a correction and
/// not a restart of the hub. [`complete`] runs it again, because a function that writes should not
/// depend on its caller having checked.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a non-empty password shorter than ten characters, an
/// unknown provider kind, or a provider the store would refuse. An empty password is accepted:
/// the desktop first run is passwordless, while a client that still sends a password keeps the
/// existing length rule.
pub fn check(run: &FirstRun) -> Result<()> {
    if run.owner.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the first run needs the owner account name".to_owned(),
        ));
    }
    let profile = if run.profile.trim().is_empty() {
        aerie_store::profiles::SOLO
    } else {
        run.profile.trim()
    };
    aerie_store::profiles::parse(profile)?;
    let pack = if run.pack.trim().is_empty() {
        crate::packs::GENERIC
    } else {
        run.pack.trim()
    };
    // A pack the build does not ship is refused before anything is written, like a bad endpoint.
    crate::packs::built_in(pack)?;
    if !run.password.is_empty() && run.password.chars().count() < 10 {
        return Err(AerieError::Invalid(
            "the owner password is shorter than ten characters".to_owned(),
        ));
    }
    if let Some(provider) = &run.provider {
        parse_kind(&provider.kind)?;
        aerie_store::providers::validate(
            &provider.name,
            &aerie_store::providers::clean_base_url(&provider.base_url),
            &provider.models,
        )?;
        // A loopback provider may have no key and a remote one may not. This is the chat path's
        // own rule, run here so the person setting the hub up learns it now rather than from a
        // hub that starts with no provider an hour later.
        aerie_llm::Config {
            base_url: aerie_store::providers::clean_base_url(&provider.base_url),
            api_key: aerie_llm::SecretKey::new(provider.api_key.clone()),
            model: provider
                .models
                .first()
                .cloned()
                .unwrap_or_else(|| "unset".to_owned()),
            reasoning_effort: None,
            reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
            tools: Vec::new(),
            headers: Vec::new(),
        }
        .validate()?;
    }
    Ok(())
}

/// Reads one provider kind, or says which ones exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for anything outside the set.
fn parse_kind(text: &str) -> Result<aerie_store::providers::Kind> {
    aerie_store::providers::Kind::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a provider kind; use {}",
            aerie_store::providers::Kind::ALL
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })
}

/// Reads one reasoning dialect, or says which ones exist.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for anything outside the set.
fn parse_reasoning(text: &str) -> Result<aerie_store::providers::ReasoningDialect> {
    aerie_store::providers::ReasoningDialect::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a reasoning dialect; use {}",
            aerie_store::providers::ReasoningDialect::names()
        ))
    })
}

/// Issues a first-run token and prints where to use it.
///
/// Called once at startup, and only while the hub has no owner. The token is printed to standard
/// output with its address and not written anywhere else: the row holds its hash, so a hub that
/// restarts issues a new one and the old one is a row that expires.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn announce(pool: &AnyPool, address: &str, actor: &str) -> Result<String> {
    let token = aerie_store::enrolment::random_secret();
    let now = aerie_core::now_unix();
    aerie_store::setup_tokens::issue(
        pool,
        aerie_store::setup_tokens::Purpose::FirstRun,
        "",
        "",
        &aerie_store::enrolment::hash_secret(&token),
        actor,
        now,
    )
    .await?;
    let _ = aerie_store::setup_tokens::prune(pool, now).await?;
    println!(
        "This hub has no owner. Open http://{address}{PATH} and paste this token:\n\n  {token}\n\n\
         It works once, for {} seconds.",
        aerie_store::setup_tokens::TTL_SECS
    );
    Ok(token)
}

/// Spends a first-run token.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails. A token that does not match is `false`.
pub async fn spend(pool: &AnyPool, token: &str, now: i64) -> Result<bool> {
    aerie_store::setup_tokens::consume(
        pool,
        &aerie_store::enrolment::hash_secret(token),
        aerie_store::setup_tokens::Purpose::FirstRun,
        "",
        "",
        now,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    async fn store() -> (Store, tempfile::TempDir) {
        let store = Store::open_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        (store, dir)
    }

    fn run(provider: Option<Provider>) -> FirstRun {
        FirstRun {
            owner: "owner".to_owned(),
            password: "a long password 1".to_owned(),
            workspace: String::new(),
            name: String::new(),
            provider,
            profile: String::new(),
            pack: String::new(),
        }
    }

    fn provider() -> Provider {
        Provider {
            name: "neuralwatt".to_owned(),
            kind: "openai-compatible".to_owned(),
            reasoning: "openai".to_owned(),
            base_url: "https://api.example.test/v1".to_owned(),
            models: vec!["a-model".to_owned()],
            api_key: "sk-the-key".to_owned(),
        }
    }

    #[tokio::test]
    async fn a_hub_with_no_owner_needs_the_wizard_and_one_with_an_owner_does_not() {
        let (store, _dir) = store().await;
        let before = status(store.pool()).await.unwrap();
        assert!(before.needs_setup && !before.has_owner && !before.has_provider);
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        complete(store.pool(), dir.path(), &run(Some(provider())))
            .await
            .unwrap();
        let after = status(store.pool()).await.unwrap();
        assert!(!after.needs_setup && after.has_owner && after.has_provider);
        store.close().await;
    }

    #[tokio::test]
    async fn the_first_run_records_how_the_person_works_and_creates_the_bots_it_names() {
        let (store, dir) = store().await;
        let mut answer = run(None);
        answer.profile = "small_team".to_owned();
        complete(store.pool(), dir.path(), &answer).await.unwrap();
        let profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        assert_eq!(profile.name, aerie_store::profiles::SMALL_TEAM);
        assert!(profile.squads && profile.board);
        let bots = aerie_store::bots::list(store.pool()).await.unwrap();
        assert_eq!(
            bots.len(),
            3,
            "the coordinator, the implementer, and the verifier"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_profile_is_refused_before_the_owner_is_written() {
        let (store, dir) = store().await;
        let mut answer = run(None);
        answer.profile = "everyone".to_owned();
        let refused = complete(store.pool(), dir.path(), &answer)
            .await
            .unwrap_err();
        assert!(refused.message().contains("solo"));
        assert!(
            !status(store.pool()).await.unwrap().has_owner,
            "a refused answer leaves the wizard open"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_hidden_profile_is_refused_before_the_owner_is_written() {
        let (store, dir) = store().await;
        aerie_store::profiles::hide(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        let offered = status(store.pool()).await.unwrap().profiles;
        assert!(!offered.iter().any(|name| name == "small_team"));
        assert!(offered.iter().any(|name| name == "custom"));
        let mut answer = run(None);
        answer.profile = "small_team".to_owned();
        let refused = complete(store.pool(), dir.path(), &answer)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("does not offer"),
            "{}",
            refused.message()
        );
        assert!(
            !status(store.pool()).await.unwrap().has_owner,
            "a refused answer leaves the wizard open"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_wizard_writes_the_owner_and_an_installation_provider_with_a_sealed_key() {
        let (store, dir) = store().await;
        complete(store.pool(), dir.path(), &run(Some(provider())))
            .await
            .unwrap();
        let owner = aerie_store::current_owner(store.pool()).await.unwrap();
        assert!(!owner.user_id.to_string().is_empty());
        let providers = aerie_store::providers::list(store.pool(), None)
            .await
            .unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name, "neuralwatt");
        assert_eq!(providers[0].base_url, "https://api.example.test/v1");
        assert!(
            providers[0].owner_user_id.is_none(),
            "the provider is the installation's"
        );
        // The key is sealed with the same master key the chat path opens it with.
        let sealed = aerie_store::providers::sealed_credential(store.pool(), None, "neuralwatt")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(sealed, "sk-the-key");
        let opened = crate::secrets::sealer(dir.path())
            .unwrap()
            .open(&sealed)
            .unwrap();
        assert_eq!(opened.expose(), "sk-the-key");
        store.close().await;
    }

    #[tokio::test]
    async fn a_first_run_without_a_provider_is_a_hub_that_serves_no_model() {
        let (store, dir) = store().await;
        complete(store.pool(), dir.path(), &run(None))
            .await
            .unwrap();
        let after = status(store.pool()).await.unwrap();
        assert!(after.has_owner && !after.has_provider);
        assert!(
            aerie_store::providers::list(store.pool(), None)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_route_closes_once_there_is_an_owner() {
        let (store, dir) = store().await;
        complete(store.pool(), dir.path(), &run(None))
            .await
            .unwrap();
        let refused = complete(store.pool(), dir.path(), &run(None))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "policy_denied", "{refused}");
        assert!(refused.message().contains("already has an owner"));
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_password_creates_an_owner_that_cannot_authenticate_with_a_password() {
        let (store, dir) = store().await;
        let mut passwordless = run(None);
        passwordless.password = String::new();
        check(&passwordless).unwrap();
        complete(store.pool(), dir.path(), &passwordless)
            .await
            .unwrap();
        assert!(status(store.pool()).await.unwrap().has_owner);
        let owner = aerie_store::current_owner(store.pool()).await.unwrap();
        let stored: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
            .bind(owner.user_id.to_string())
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert!(!aerie_store::auth::verify_password(&stored, ""));
        assert!(!aerie_store::auth::verify_password(
            &stored,
            "a long password 1"
        ));
        store.close().await;
    }

    #[tokio::test]
    async fn a_short_password_and_an_unknown_kind_are_refused_before_anything_is_written() {
        let (store, dir) = store().await;
        let mut short = run(None);
        short.password = "short".to_owned();
        assert!(complete(store.pool(), dir.path(), &short).await.is_err());
        assert!(status(store.pool()).await.unwrap().needs_setup);

        let mut bad = provider();
        bad.kind = "nonsense".to_owned();
        assert!(
            complete(store.pool(), dir.path(), &run(Some(bad)))
                .await
                .is_err()
        );
        assert!(status(store.pool()).await.unwrap().needs_setup);
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_provider_without_a_key_is_refused_where_it_is_added() {
        // The chat path refuses an empty key for a remote endpoint, and the wizard runs the same
        // rule before anything is written: a hub that was set up with a provider it can never use
        // is worse than one that was told to add a key.
        let (store, dir) = store().await;
        let mut remote = provider();
        remote.api_key = String::new();
        let refused = check(&run(Some(remote))).unwrap_err();
        assert!(refused.message().contains("needs a key"), "{refused}");
        assert!(status(store.pool()).await.unwrap().needs_setup);

        // A loopback provider may have none: a local Ollama authenticates nothing.
        let local = Provider {
            name: "ollama".to_owned(),
            kind: "ollama".to_owned(),
            reasoning: "openai".to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            models: vec!["llama3".to_owned()],
            api_key: String::new(),
        };
        check(&run(Some(local))).unwrap();
        let mut local = provider();
        local.name = "ollama".to_owned();
        local.kind = "ollama".to_owned();
        local.base_url = "http://127.0.0.1:11434/v1".to_owned();
        local.api_key = String::new();
        complete(store.pool(), dir.path(), &run(Some(local)))
            .await
            .unwrap();
        let providers = aerie_store::providers::list(store.pool(), None)
            .await
            .unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].kind, aerie_store::providers::Kind::Ollama);
        store.close().await;
    }

    #[tokio::test]
    async fn a_first_run_token_is_spent_once_and_only_for_the_first_run() {
        let (store, _dir) = store().await;
        let token = announce(store.pool(), "127.0.0.1:8080", "owner")
            .await
            .unwrap();
        assert!(
            spend(store.pool(), &token, aerie_core::now_unix())
                .await
                .unwrap()
        );
        assert!(
            !spend(store.pool(), &token, aerie_core::now_unix())
                .await
                .unwrap()
        );
        // A provider token cannot open the wizard.
        let provider_token = "a-provider-token";
        aerie_store::setup_tokens::issue(
            store.pool(),
            aerie_store::setup_tokens::Purpose::Provider,
            "vault",
            "vault",
            &aerie_store::enrolment::hash_secret(provider_token),
            "owner",
            aerie_core::now_unix(),
        )
        .await
        .unwrap();
        assert!(
            !spend(store.pool(), provider_token, aerie_core::now_unix())
                .await
                .unwrap()
        );
        store.close().await;
    }
}
