//! Model providers: one row per provider instance, owned by one person.
//!
//! ADR 0019 is the design. A provider is a name, a kind, a base URL, the models it
//! may serve, and a credential that is already sealed when it arrives here: this
//! module never sees a plaintext credential, and the only reader of the sealed
//! value is [`sealed_credential`], whose caller opens it with the master key.
//!
//! The row with no owner is the installation's provider. It is what the
//! environment variables used to be, and it exists so a single-account
//! installation keeps its settings and so the grant table has a row to point at
//! when the operator is the only grantor.
//!
//! Two rules are refusals here rather than shapes in the schema:
//!
//! - A base URL is `https`, or it is a loopback `http` address. A remote plaintext
//!   provider would put a credential on the wire in clear, which is the one thing
//!   this table exists to prevent.
//! - A provider serves at least one model. A provider with no models is a row that
//!   cannot be used and cannot be reviewed for what it permits.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// What a provider speaks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// An OpenAI-compatible endpoint.
    OpenAICompatible,
    /// A local Ollama server.
    Ollama,
    /// NeuralWatt.
    Neuralwatt,
}

impl Kind {
    /// Every kind the schema accepts.
    pub const ALL: [Self; 3] = [Self::OpenAICompatible, Self::Ollama, Self::Neuralwatt];

    /// The kind as the schema spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAICompatible => "openai-compatible",
            Self::Ollama => "ollama",
            Self::Neuralwatt => "neuralwatt",
        }
    }

    /// Reads a kind, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "openai-compatible" => Some(Self::OpenAICompatible),
            "ollama" => Some(Self::Ollama),
            "neuralwatt" => Some(Self::Neuralwatt),
            _ => None,
        }
    }

    /// Every kind as text, for a refusal that tells the caller what to use.
    #[must_use]
    pub fn names() -> String {
        Self::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The shape a provider reads the per-job reasoning effort in.
///
/// The effort's level is the same everywhere; only the key that carries it differs. The parser is
/// closed, so a row that says something else is refused rather than sent as a guess.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReasoningDialect {
    /// A top-level `"reasoning_effort": <level>`: OpenAI, NeuralWatt, Nous Portal, Ollama, vLLM.
    OpenAi,
    /// OpenRouter's `"reasoning": {"effort": <level>}`.
    OpenRouter,
    /// No key: a strict OpenAI-compatible endpoint that rejects a field it does not know.
    Omitted,
}

impl ReasoningDialect {
    /// Every dialect the schema accepts.
    pub const ALL: [Self; 3] = [Self::OpenAi, Self::OpenRouter, Self::Omitted];

    /// The dialect as the schema spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::Omitted => "omitted",
        }
    }

    /// Reads a dialect, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "openai" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            "omitted" => Some(Self::Omitted),
            _ => None,
        }
    }

    /// Every dialect as text, for a refusal that tells the caller what to use.
    #[must_use]
    pub fn names() -> String {
        Self::ALL
            .iter()
            .map(|dialect| dialect.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl std::fmt::Display for ReasoningDialect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One provider a person can start from: a name, where it is, and whether it needs a key.
///
/// A preset fills a form and nothing else: the person may change every field, and a preset never
/// writes a provider row by itself ([`add`] is the write). The list is code rather than a table
/// because it is a statement about endpoints that are likely to exist, not a fact about this
/// installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preset {
    /// The name the button shows.
    pub name: &'static str,
    /// What it speaks.
    pub kind: Kind,
    /// The base URL the client appends to.
    pub base_url: &'static str,
    /// Whether a remote endpoint needs a credential. Loopback does not.
    pub needs_key: bool,
    /// The shape this preset's endpoint reads the reasoning effort in.
    pub reasoning: ReasoningDialect,
}

/// The presets the wizard and the provider form offer, in the order the design names them.
pub const PRESETS: [Preset; 7] = [
    Preset {
        name: "OpenAI",
        kind: Kind::OpenAICompatible,
        base_url: "https://api.openai.com/v1",
        needs_key: true,
        reasoning: ReasoningDialect::OpenAi,
    },
    Preset {
        name: "NeuralWatt",
        kind: Kind::Neuralwatt,
        base_url: "https://api.neuralwatt.com/v1",
        needs_key: true,
        reasoning: ReasoningDialect::OpenAi,
    },
    Preset {
        name: "OpenRouter",
        kind: Kind::OpenAICompatible,
        base_url: "https://openrouter.ai/api/v1",
        needs_key: true,
        reasoning: ReasoningDialect::OpenRouter,
    },
    Preset {
        // A Nous Portal key is used with OpenRouter-style model names.
        name: "Nous Portal",
        kind: Kind::OpenAICompatible,
        base_url: "https://inference-api.nousresearch.com/v1",
        needs_key: true,
        reasoning: ReasoningDialect::OpenAi,
    },
    Preset {
        name: "Ollama",
        kind: Kind::Ollama,
        base_url: "http://127.0.0.1:11434/v1",
        needs_key: false,
        reasoning: ReasoningDialect::OpenAi,
    },
    Preset {
        // vLLM runs on the same machine by default, so it is the loopback example.
        name: "vLLM",
        kind: Kind::OpenAICompatible,
        base_url: "http://127.0.0.1:8000/v1",
        needs_key: false,
        reasoning: ReasoningDialect::OpenAi,
    },
    Preset {
        name: "Custom",
        kind: Kind::OpenAICompatible,
        base_url: "",
        needs_key: false,
        reasoning: ReasoningDialect::OpenAi,
    },
];

/// Returns the preset a name names, compared without case or surrounding space.
#[must_use]
pub fn preset(name: &str) -> Option<&'static Preset> {
    let name = name.trim();
    PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(name))
}

/// One model provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provider {
    /// The provider identifier.
    pub id: String,
    /// The account that owns it, or `None` for the installation's provider.
    pub owner_user_id: Option<String>,
    /// The name, unique per owner.
    pub name: String,
    /// What it speaks.
    pub kind: Kind,
    /// Where it is.
    pub base_url: String,
    /// The shape it reads the reasoning effort in.
    pub reasoning: ReasoningDialect,
    /// The models it may serve.
    pub models: Vec<String>,
    /// False once it is disabled. A disabled provider is kept, not deleted.
    pub enabled: bool,
}

/// True when the URL is safe to send a credential to.
///
/// `https` everywhere, or plaintext to a loopback address. A remote plaintext
/// target cannot be expressed, which is the same rule the secret providers follow.
fn transport_safe(url: &str) -> bool {
    let rest = match url.strip_prefix("https://") {
        Some(rest) => return !rest.is_empty(),
        None => url.strip_prefix("http://").unwrap_or(""),
    };
    if rest.is_empty() {
        return false;
    }
    let host = rest
        .split(['/', ':', '?'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Adds one provider and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad name, an unknown kind, an unsafe URL,
/// no models, or a name this owner already uses, and [`AerieError::Storage`] when
/// the insert fails.
#[allow(clippy::too_many_arguments)]
pub async fn add(
    pool: &AnyPool,
    owner: Option<&str>,
    name: &str,
    kind: Kind,
    reasoning: ReasoningDialect,
    base_url: &str,
    sealed_credential: &str,
    models: &[String],
) -> Result<String> {
    // One stored shape, whichever writer this is: the CLI, the first-run page, and the window all
    // end up here, and a URL that already ends in the path a client appends is a 404 waiting to
    // happen (ADR 0042).
    let base_url = clean_base_url(base_url);
    validate(name, &base_url, models)?;
    let name = name.trim();
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM model_providers WHERE name = $1 AND \
         ((owner_user_id = $2) OR (owner_user_id IS NULL AND $2 IS NULL))",
    )
    .bind(name)
    .bind(owner)
    .fetch_optional(pool)
    .await?;
    if existing.is_some() {
        return Err(AerieError::Invalid(format!(
            "a provider named {name:?} already exists for this owner"
        )));
    }
    let models_json = serde_json::to_string(models)
        .map_err(|e| AerieError::Invalid(format!("the models are not a list: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO model_providers \
         (id, owner_user_id, name, kind, reasoning, base_url, sealed_credential, \
          allowed_models_json, enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, $9)",
    )
    .bind(&id)
    .bind(owner)
    .bind(name)
    .bind(kind.as_str())
    .bind(reasoning.as_str())
    .bind(base_url)
    .bind(sealed_credential.trim())
    .bind(&models_json)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Checks the parts of a provider that do not need the database.
///
/// This is what a caller can run before it writes anything else. The first-run wizard needs it:
/// a wizard that created the owner and then refused the endpoint would leave a hub that is set up
/// with no provider and no way back into the page.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty or malformed name, an address that is not safe to
/// send a credential to, and a list with no models.
pub fn validate(name: &str, base_url: &str, models: &[String]) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("the provider name is empty".to_owned()));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(AerieError::Invalid(format!(
            "the provider name {name:?} holds a character a name cannot carry; use lowercase \
             letters, digits, and -"
        )));
    }
    if !transport_safe(base_url.trim()) {
        return Err(AerieError::Invalid(format!(
            "the provider address {base_url:?} is not safe; use https, or http to a loopback address"
        )));
    }
    if models.is_empty() {
        return Err(AerieError::Invalid(
            "a provider serves at least one model".to_owned(),
        ));
    }
    Ok(())
}

/// The provider this installation answers with.
///
/// **A choice, not an ordering.** The provider a person configured is the one they expect to be
/// used, and `ORDER BY name` is not that: an installation with two rows used whichever name sorted
/// first, so a newer provider could be saved and silently ignored. The choice is stored under the
/// `provider` settings key; a row that no longer exists or is disabled is not honoured, and an
/// installation that has never chosen falls back to the most recently updated provider — the last
/// one somebody edited — and only then to name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails or a models column is not a list.
pub async fn active(pool: &AnyPool) -> Result<Option<Provider>> {
    let chosen = sqlx::query("SELECT value FROM settings WHERE key = 'provider'")
        .fetch_optional(pool)
        .await?
        .map(|row| row.get::<String, _>("value"))
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if let Some(name) = chosen
        && let Some(provider) = list(pool, None)
            .await?
            .into_iter()
            .find(|provider| provider.name == name && provider.enabled)
    {
        return Ok(Some(provider));
    }
    let recent = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers WHERE owner_user_id IS NULL AND enabled = 1 \
         ORDER BY updated_at DESC, name LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    if let Some(row) = recent {
        return Ok(Some(row_to_provider(&row)?));
    }
    Ok(list(pool, None)
        .await?
        .into_iter()
        .find(|provider| provider.enabled))
}

/// The base URL as an OpenAI-compatible client needs it: the part before the path it appends.
///
/// A person pastes what the provider's own documentation shows, and for an OpenAI-compatible
/// service that is often `…/v1/chat/completions`. The hub appends `/chat/completions` itself, so a
/// URL that already ends in it asks for it twice and every message is a 404 that looks like the
/// endpoint is down. One stored shape is better than a rule a person has to know.
#[must_use]
pub fn clean_base_url(base_url: &str) -> String {
    let mut url = base_url.trim().trim_end_matches('/').to_owned();
    for suffix in ["/chat/completions", "/completions"] {
        if let Some(stripped) = url.strip_suffix(suffix) {
            url = stripped.trim_end_matches('/').to_owned();
            break;
        }
    }
    url
}

/// Returns the providers one owner can see, in name order.
///
/// The installation's providers are visible to every owner, because they are what
/// the whole hub uses. A user's own providers are visible only to them.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails or a models column is not a
/// list.
pub async fn list(pool: &AnyPool, owner: Option<&str>) -> Result<Vec<Provider>> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers WHERE owner_user_id IS NULL OR owner_user_id = $1 \
         ORDER BY name",
    )
    .bind(owner)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_provider).collect()
}

/// Returns every provider row, in name order, whoever owns it.
///
/// This is what the router reads: a grant is the permission, so a provider the caller cannot see
/// through [`list`] is still one they may be allowed to use, and enumerating only the caller's own
/// rows would hide the models their grants open.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails or a models column is not a list.
pub async fn all(pool: &AnyPool) -> Result<Vec<Provider>> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers ORDER BY name, id",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_provider).collect()
}

/// Returns one provider by name, preferring the owner's own row.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such provider is visible, and
/// [`AerieError::Storage`] when the row cannot be read.
pub async fn resolve(pool: &AnyPool, owner: Option<&str>, name: &str) -> Result<Provider> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers WHERE name = $1 AND (owner_user_id IS NULL OR owner_user_id = $2) \
         ORDER BY owner_user_id IS NULL, id LIMIT 1",
    )
    .bind(name)
    .bind(owner)
    .fetch_all(pool)
    .await?;
    match rows.first() {
        Some(row) => row_to_provider(row),
        None => Err(AerieError::NotFound(format!(
            "a provider named {name:?} for this owner"
        ))),
    }
}

/// Returns the enabled provider whose address matches, if any.
///
/// The hub's configuration names an address and not a row, so this is how a
/// configured provider is connected to the row that decides who may use it. When
/// two rows share an address the first by name wins, and the caller is expected to
/// have made the addresses distinct.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn by_base_url(pool: &AnyPool, base_url: &str) -> Result<Option<Provider>> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers WHERE base_url = $1 AND enabled = 1 ORDER BY name, id LIMIT 1",
    )
    .bind(clean_base_url(base_url))
    .fetch_all(pool)
    .await?;
    match rows.first() {
        Some(row) => row_to_provider(row).map(Some),
        None => Ok(None),
    }
}

/// Returns one provider row by its identifier, whoever owns it.
///
/// A route names a provider by identifier because the identifier is what the price row and the
/// grant row hold; only a person has the name. This is the read that turns the answer back into a
/// row, and it deliberately does not filter by owner: the whole point of a grant is that the
/// provider is not the caller's.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read, and
/// [`AerieError::NotFound`] when there is no such provider.
pub async fn by_id(pool: &AnyPool, id: &str) -> Result<Provider> {
    let rows = sqlx::query(
        "SELECT id, owner_user_id, name, kind, reasoning, base_url, allowed_models_json, enabled \
         FROM model_providers WHERE id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    match rows.first() {
        Some(row) => row_to_provider(row),
        None => Err(AerieError::NotFound(format!(
            "a provider with the identifier {id:?}"
        ))),
    }
}

/// Returns the sealed credential of one provider.
///
/// The caller opens it with the master key. This function returns bytes that are
/// useless to anything else, which is why it is the only reader.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such provider is visible.
pub async fn sealed_credential(
    pool: &AnyPool,
    owner: Option<&str>,
    name: &str,
) -> Result<Option<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT sealed_credential FROM model_providers WHERE name = $1 AND \
         (owner_user_id IS NULL OR owner_user_id = $2) \
         ORDER BY owner_user_id IS NULL, id LIMIT 1",
    )
    .bind(name)
    .bind(owner)
    .fetch_all(pool)
    .await?;
    match rows.first() {
        Some(sealed) => Ok(Some(sealed.clone()).filter(|value| !value.is_empty())),
        None => Err(AerieError::NotFound(format!(
            "a provider named {name:?} for this owner"
        ))),
    }
}

/// Returns the sealed credential of one provider, by identifier.
///
/// A route has the identifier and not necessarily a row it may look up by owner: the provider it
/// chose is usually somebody else's. The value is still sealed, so the caller needs the master key
/// either way.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn sealed_credential_of(pool: &AnyPool, provider_id: &str) -> Result<Option<String>> {
    let sealed: Option<String> =
        sqlx::query_scalar("SELECT sealed_credential FROM model_providers WHERE id = $1")
            .bind(provider_id)
            .fetch_optional(pool)
            .await?;
    Ok(sealed.filter(|value| !value.trim().is_empty()))
}

/// Replaces the list of models one provider serves, by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the list is empty and [`AerieError::NotFound`] when no
/// provider has that identifier.
pub async fn set_models(pool: &AnyPool, provider_id: &str, models: &[String]) -> Result<()> {
    if models.is_empty() {
        return Err(AerieError::Invalid(
            "a provider serves at least one model".to_owned(),
        ));
    }
    let models_json = serde_json::to_string(models)
        .map_err(|e| AerieError::Invalid(format!("the models are not a list: {e}")))?;
    let changed = sqlx::query(
        "UPDATE model_providers SET allowed_models_json = $1, updated_at = $2 WHERE id = $3",
    )
    .bind(&models_json)
    .bind(now_unix())
    .bind(provider_id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "a provider with the identifier {provider_id:?}"
        )));
    }
    Ok(())
}

/// Sets whether one provider is enabled.
///
/// A provider is disabled rather than deleted: a grant and a call history point at
/// it, and a row that disappears takes both with it.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the owner has no such provider.
pub async fn set_enabled(
    pool: &AnyPool,
    owner: Option<&str>,
    name: &str,
    enabled: bool,
) -> Result<()> {
    let provider = resolve(pool, owner, name).await?;
    sqlx::query("UPDATE model_providers SET enabled = $2, updated_at = $3 WHERE id = $1")
        .bind(&provider.id)
        .bind(i64::from(u8::from(enabled)))
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

fn row_to_provider(row: &sqlx::any::AnyRow) -> Result<Provider> {
    let kind: String = row.try_get("kind")?;
    let kind = Kind::parse(&kind)
        .ok_or_else(|| AerieError::Storage(format!("{kind:?} is not a provider kind")))?;
    // A row written before migration 0170 has no value here. That is the migration's default, and
    // anything else that is not one of the three dialects is refused rather than guessed.
    let reasoning: String = row
        .try_get("reasoning")
        .unwrap_or_else(|_| "openai".to_owned());
    let reasoning = ReasoningDialect::parse(&reasoning)
        .ok_or_else(|| AerieError::Storage(format!("{reasoning:?} is not a reasoning dialect")))?;
    let models: String = row.try_get("allowed_models_json")?;
    Ok(Provider {
        id: row.try_get("id")?,
        owner_user_id: row.try_get("owner_user_id")?,
        name: row.try_get("name")?,
        kind,
        reasoning,
        base_url: row.try_get("base_url")?,
        models: serde_json::from_str(&models)
            .map_err(|e| AerieError::Storage(format!("the models are not a list: {e}")))?,
        enabled: row.try_get::<i64, _>("enabled")? == 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn owner(store: &Store, name: &str) -> String {
        crate::users::create(
            store.pool(),
            name,
            "a long password 1",
            crate::users::Role::Member,
        )
        .await
        .unwrap()
        .id
        .to_string()
    }

    fn models() -> Vec<String> {
        vec!["qwen3-coder".to_owned()]
    }

    #[test]
    fn the_presets_name_their_endpoints_and_resolve_without_case() {
        assert_eq!(PRESETS.len(), 7, "{PRESETS:?}");

        let nous = preset("nous portal").expect("Nous Portal resolves without case");
        assert_eq!(nous.name, "Nous Portal");
        assert_eq!(nous.kind, Kind::OpenAICompatible);
        assert_eq!(
            nous.base_url, "https://inference-api.nousresearch.com/v1",
            "the preset points at the documented Nous Portal endpoint"
        );
        assert!(nous.needs_key, "a remote endpoint needs a key");
        assert_eq!(
            nous.reasoning,
            ReasoningDialect::OpenAi,
            "Nous Portal reads the top-level effort key"
        );

        let openrouter = preset("openrouter").expect("OpenRouter resolves without case");
        assert_eq!(
            openrouter.reasoning,
            ReasoningDialect::OpenRouter,
            "OpenRouter reads the documented reasoning object"
        );

        let vllm = preset("vllm").expect("vLLM resolves without case");
        assert_eq!(vllm.name, "vLLM");
        assert_eq!(vllm.kind, Kind::OpenAICompatible);
        assert_eq!(
            vllm.base_url, "http://127.0.0.1:8000/v1",
            "the preset points at the default vLLM server"
        );
        assert!(
            !vllm.needs_key,
            "a loopback endpoint needs no key: the transport rule allows an empty one"
        );

        let names: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        assert_eq!(
            names,
            vec![
                "OpenAI",
                "NeuralWatt",
                "OpenRouter",
                "Nous Portal",
                "Ollama",
                "vLLM",
                "Custom",
            ],
            "the wizard offers the presets in the design's order"
        );
    }

    #[tokio::test]
    async fn a_provider_is_added_listed_and_never_hands_back_a_plaintext_credential() {
        let store = Store::open_memory().await.unwrap();
        let ada = owner(&store, "ada").await;
        let id = add(
            store.pool(),
            Some(&ada),
            "my-ollama",
            Kind::Ollama,
            ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434",
            "sealed-bytes",
            &models(),
        )
        .await
        .unwrap();
        assert!(!id.is_empty());
        let listed = list(store.pool(), Some(&ada)).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "my-ollama");
        assert_eq!(listed[0].kind, Kind::Ollama);
        // The row the interface reads has no credential field at all.
        assert_eq!(
            sealed_credential(store.pool(), Some(&ada), "my-ollama")
                .await
                .unwrap()
                .as_deref(),
            Some("sealed-bytes")
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_plaintext_address_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let refused = add(
            store.pool(),
            None,
            "remote",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "http://api.example.com/v1",
            "sealed",
            &models(),
        )
        .await;
        assert!(refused.is_err(), "a plaintext remote provider was accepted");
        let loopback = add(
            store.pool(),
            None,
            "local",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "http://localhost:8080/v1",
            "sealed",
            &models(),
        )
        .await;
        assert!(loopback.is_ok(), "a loopback provider was refused");
        store.close().await;
    }

    #[tokio::test]
    async fn a_provider_with_no_models_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let refused = add(
            store.pool(),
            None,
            "empty",
            Kind::Neuralwatt,
            ReasoningDialect::OpenAi,
            "https://api.neuralwatt.example/v1",
            "sealed",
            &[],
        )
        .await;
        assert!(refused.is_err(), "a provider with no models was accepted");
        store.close().await;
    }

    #[tokio::test]
    async fn two_owners_can_use_the_same_name_and_one_owner_cannot() {
        let store = Store::open_memory().await.unwrap();
        let ada = owner(&store, "ada").await;
        let bob = owner(&store, "bob").await;
        add(
            store.pool(),
            Some(&ada),
            "mine",
            Kind::Ollama,
            ReasoningDialect::OpenAi,
            "https://a.example",
            "",
            &models(),
        )
        .await
        .unwrap();
        add(
            store.pool(),
            Some(&bob),
            "mine",
            Kind::Ollama,
            ReasoningDialect::OpenAi,
            "https://b.example",
            "",
            &models(),
        )
        .await
        .unwrap();
        let again = add(
            store.pool(),
            Some(&ada),
            "mine",
            Kind::Ollama,
            ReasoningDialect::OpenAi,
            "https://c.example",
            "",
            &models(),
        )
        .await;
        assert!(again.is_err(), "one owner held two providers with one name");
        // Each owner resolves their own row, not the other's.
        let ada_row = resolve(store.pool(), Some(&ada), "mine").await.unwrap();
        assert_eq!(ada_row.base_url, "https://a.example");
        let bob_row = resolve(store.pool(), Some(&bob), "mine").await.unwrap();
        assert_eq!(bob_row.base_url, "https://b.example");
        store.close().await;
    }

    #[tokio::test]
    async fn the_installation_provider_is_visible_to_every_owner() {
        let store = Store::open_memory().await.unwrap();
        let ada = owner(&store, "ada").await;
        add(
            store.pool(),
            None,
            "installation",
            Kind::Neuralwatt,
            ReasoningDialect::OpenAi,
            "https://api.example",
            "sealed",
            &models(),
        )
        .await
        .unwrap();
        let seen = list(store.pool(), Some(&ada)).await.unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].owner_user_id.is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn the_active_provider_is_the_one_that_was_chosen() {
        // `ORDER BY name` used to decide this, so a second provider could be saved and then ignored:
        // the installation answered with whichever name sorted first.
        let store = Store::open_memory().await.unwrap();
        for name in ["aaa-first", "zzz-chosen"] {
            // A second apart, because the fallback is "most recently updated" and two rows written
            // in the same second have no order to be in. A tie falls back to name, which is
            // deterministic and is what this asserts.
            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            add(
                store.pool(),
                None,
                name,
                Kind::OpenAICompatible,
                ReasoningDialect::OpenAi,
                "https://api.example/v1",
                "",
                &models(),
            )
            .await
            .unwrap();
        }
        let chosen = super::active(store.pool()).await.unwrap().unwrap();
        assert_eq!(
            chosen.name, "zzz-chosen",
            "with no choice recorded, the most recently written provider is the one in use"
        );

        crate::settings::set_provider(store.pool(), "aaa-first")
            .await
            .unwrap();
        let chosen = super::active(store.pool()).await.unwrap().unwrap();
        assert_eq!(chosen.name, "aaa-first", "the recorded choice wins");

        // A choice that is disabled is not a choice: a provider somebody turned off must not answer.
        set_enabled(store.pool(), None, "aaa-first", false)
            .await
            .unwrap();
        let chosen = super::active(store.pool()).await.unwrap().unwrap();
        assert_eq!(chosen.name, "zzz-chosen");
        store.close().await;
    }

    #[tokio::test]
    async fn a_pasted_request_url_is_stored_as_a_base_whichever_writer_sent_it() {
        // The window, the first run, and the CLI all end here, so the shape is enforced here rather
        // than in three places that can disagree.
        let store = Store::open_memory().await.unwrap();
        add(
            store.pool(),
            None,
            "pasted",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "https://api.example.com/v1/chat/completions",
            "",
            &models(),
        )
        .await
        .unwrap();
        let row = resolve(store.pool(), None, "pasted").await.unwrap();
        assert_eq!(row.base_url, "https://api.example.com/v1");

        update(
            store.pool(),
            None,
            "pasted",
            ReasoningDialect::OpenAi,
            "https://api.example.com/v2/completions",
            None,
            &models(),
        )
        .await
        .unwrap();
        let row = resolve(store.pool(), None, "pasted").await.unwrap();
        assert_eq!(row.base_url, "https://api.example.com/v2");
        store.close().await;
    }

    #[test]
    fn a_base_url_pasted_from_a_documentation_page_is_cut_back_to_the_base() {
        // The hub appends `/chat/completions` itself, so a URL that ends in it asks twice and every
        // message is a 404 that reads like the endpoint is down.
        assert_eq!(
            clean_base_url("https://api.example.com/v1/chat/completions"),
            "https://api.example.com/v1"
        );
        assert_eq!(
            clean_base_url(" https://api.example.com/v1/ "),
            "https://api.example.com/v1"
        );
        assert_eq!(
            clean_base_url("https://api.example.com/v1"),
            "https://api.example.com/v1"
        );
        assert_eq!(
            clean_base_url("https://api.example.com/v1/completions"),
            "https://api.example.com/v1"
        );
    }

    #[test]
    fn every_preset_names_the_dialect_its_endpoint_reads() {
        for preset in PRESETS {
            let expected = if preset.name == "OpenRouter" {
                ReasoningDialect::OpenRouter
            } else {
                ReasoningDialect::OpenAi
            };
            assert_eq!(
                preset.reasoning, expected,
                "{} reads the wrong reasoning dialect",
                preset.name
            );
        }
    }

    #[test]
    fn a_reasoning_dialect_is_one_of_three_spellings_and_nothing_else() {
        for dialect in ReasoningDialect::ALL {
            assert_eq!(
                ReasoningDialect::parse(dialect.as_str()),
                Some(dialect),
                "{dialect} does not round trip"
            );
            assert_eq!(dialect.to_string(), dialect.as_str());
        }
        // A typo is refused rather than defaulted to the shape that happens to be first.
        assert_eq!(ReasoningDialect::parse("OpenAI"), None);
        assert_eq!(ReasoningDialect::parse("openai_effort"), None);
        assert_eq!(ReasoningDialect::parse(""), None);
        assert_eq!(
            ReasoningDialect::names(),
            "openai, openrouter, omitted",
            "a refusal names every dialect"
        );
    }

    #[tokio::test]
    async fn a_provider_round_trips_its_reasoning_dialect_through_add_and_update() {
        let store = Store::open_memory().await.unwrap();
        add(
            store.pool(),
            None,
            "router",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenRouter,
            "https://openrouter.ai/api/v1",
            "sealed",
            &models(),
        )
        .await
        .unwrap();
        let stored = resolve(store.pool(), None, "router").await.unwrap();
        assert_eq!(
            stored.reasoning,
            ReasoningDialect::OpenRouter,
            "add wrote the dialect the caller named"
        );

        update(
            store.pool(),
            None,
            "router",
            ReasoningDialect::Omitted,
            "https://openrouter.ai/api/v1",
            None,
            &models(),
        )
        .await
        .unwrap();
        let stored = resolve(store.pool(), None, "router").await.unwrap();
        assert_eq!(
            stored.reasoning,
            ReasoningDialect::Omitted,
            "update replaced the dialect"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_provider_is_kept_and_says_so() {
        let store = Store::open_memory().await.unwrap();
        add(
            store.pool(),
            None,
            "main",
            Kind::Ollama,
            ReasoningDialect::OpenAi,
            "https://a.example",
            "",
            &models(),
        )
        .await
        .unwrap();
        set_enabled(store.pool(), None, "main", false)
            .await
            .unwrap();
        let row = resolve(store.pool(), None, "main").await.unwrap();
        assert!(!row.enabled, "a disabled provider still says enabled");
        store.close().await;
    }
}

/// Returns how many provider rows hold a sealed credential.
///
/// A caller that is about to create a master key asks this first: a key is only safe to create when
/// nothing is sealed, because a new key cannot open an old value.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn sealed_count(pool: &AnyPool) -> Result<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM model_providers \
         WHERE sealed_credential IS NOT NULL AND sealed_credential <> ''",
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Changes the address, the credential, and the model list of one provider.
///
/// The name is the identity and does not change: renaming would leave every bot and every binding
/// that names this endpoint pointing at nothing, and a new name is a new endpoint. The credential is
/// `None` when the caller is not changing it, which is the common case — a person who edits the
/// address should not have to retype a key they cannot see.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such provider is visible, and
/// [`AerieError::Invalid`] when the address or the model list fails [`validate`], because an
/// endpoint that cannot serve a model is not worth saving.
pub async fn update(
    pool: &AnyPool,
    owner: Option<&str>,
    name: &str,
    reasoning: ReasoningDialect,
    base_url: &str,
    sealed_credential: Option<&str>,
    models: &[String],
) -> Result<()> {
    let name = name.trim();
    let base_url = clean_base_url(base_url);
    validate(name, &base_url, models)?;
    let models_json = serde_json::to_string(models)
        .map_err(|e| AerieError::Invalid(format!("the models are not a list: {e}")))?;
    let changed = match sealed_credential {
        Some(sealed) => {
            sqlx::query(
                "UPDATE model_providers SET reasoning = $1, base_url = $2, sealed_credential = $3, \
                 allowed_models_json = $4, updated_at = $5 \
                 WHERE name = $6 AND ((owner_user_id = $7) OR (owner_user_id IS NULL AND $7 IS NULL))",
            )
            .bind(reasoning.as_str())
            .bind(&base_url)
            .bind(sealed.trim())
            .bind(&models_json)
            .bind(now_unix())
            .bind(name)
            .bind(owner)
            .execute(pool)
            .await?
            .rows_affected()
        }
        None => {
            sqlx::query(
                "UPDATE model_providers SET reasoning = $1, base_url = $2, allowed_models_json = $3, \
                 updated_at = $4 \
                 WHERE name = $5 AND ((owner_user_id = $6) OR (owner_user_id IS NULL AND $6 IS NULL))",
            )
            .bind(reasoning.as_str())
            .bind(&base_url)
            .bind(&models_json)
            .bind(now_unix())
            .bind(name)
            .bind(owner)
            .execute(pool)
            .await?
            .rows_affected()
        }
    };
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "a provider named {name:?} for this owner"
        )));
    }
    Ok(())
}

/// Removes one provider.
///
/// A provider is removed rather than disabled when the endpoint is gone: a disabled row still shows
/// in a picker and still counts as configured, which is the state that makes a person ask why a
/// model is offered and then refused.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such provider is visible.
pub async fn remove(pool: &AnyPool, owner: Option<&str>, name: &str) -> Result<()> {
    let removed = sqlx::query(
        "DELETE FROM model_providers WHERE name = $1 AND \
         ((owner_user_id = $2) OR (owner_user_id IS NULL AND $2 IS NULL))",
    )
    .bind(name.trim())
    .bind(owner)
    .execute(pool)
    .await?
    .rows_affected();
    if removed == 0 {
        return Err(AerieError::NotFound(format!(
            "a provider named {:?} for this owner",
            name.trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    async fn with_one(store: &crate::Store) -> String {
        add(
            store.pool(),
            None,
            "default",
            Kind::OpenAICompatible,
            ReasoningDialect::OpenAi,
            "https://api.example.com/v1",
            "sealed-one",
            &["first-model".to_owned()],
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn an_edit_that_names_no_credential_keeps_the_stored_one() {
        let store = crate::Store::open_memory().await.unwrap();
        with_one(&store).await;
        update(
            store.pool(),
            None,
            "default",
            ReasoningDialect::OpenAi,
            "https://api.other.com/v1",
            None,
            &["second-model".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(
            sealed_credential(store.pool(), None, "default")
                .await
                .unwrap()
                .as_deref(),
            Some("sealed-one"),
            "the key a person cannot see survives an edit of the address"
        );
        let provider = resolve(store.pool(), None, "default").await.unwrap();
        assert_eq!(provider.base_url, "https://api.other.com/v1");
        assert_eq!(provider.models, vec!["second-model".to_owned()]);
    }

    #[tokio::test]
    async fn an_edit_that_names_a_credential_replaces_it() {
        let store = crate::Store::open_memory().await.unwrap();
        with_one(&store).await;
        update(
            store.pool(),
            None,
            "default",
            ReasoningDialect::OpenAi,
            "https://api.example.com/v1",
            Some("sealed-two"),
            &["first-model".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(
            sealed_credential(store.pool(), None, "default")
                .await
                .unwrap()
                .as_deref(),
            Some("sealed-two")
        );
    }

    #[tokio::test]
    async fn an_edit_with_no_models_is_refused_and_changes_nothing() {
        let store = crate::Store::open_memory().await.unwrap();
        with_one(&store).await;
        assert!(
            update(
                store.pool(),
                None,
                "default",
                ReasoningDialect::OpenAi,
                "https://api.example.com/v1",
                None,
                &[]
            )
            .await
            .is_err()
        );
        let provider = resolve(store.pool(), None, "default").await.unwrap();
        assert_eq!(provider.models, vec!["first-model".to_owned()]);
    }

    #[tokio::test]
    async fn editing_something_that_is_not_there_says_so() {
        let store = crate::Store::open_memory().await.unwrap();
        assert!(
            update(
                store.pool(),
                None,
                "missing",
                ReasoningDialect::OpenAi,
                "https://api.example.com/v1",
                None,
                &["a-model".to_owned()]
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn a_removed_endpoint_is_gone_and_a_second_removal_says_so() {
        let store = crate::Store::open_memory().await.unwrap();
        with_one(&store).await;
        remove(store.pool(), None, "default").await.unwrap();
        assert!(list(store.pool(), None).await.unwrap().is_empty());
        assert!(remove(store.pool(), None, "default").await.is_err());
    }
}
