//! The installation's model providers, as the window reads and changes them.
//!
//! The first run is a page a hub serves once ([`crate::setup`]). After it, the provider a person
//! typed there was editable only by a command at a terminal, which is exactly the surface a person
//! who mistyped a key does not have in front of them: the window they just used to set the hub up
//! could not show what it stored, could not replace the key, and could not move the endpoint.
//!
//! So this route is the same facts, on the same machine, for a hub that already has an owner. It is
//! a loopback write like [`crate::api::RENAME_PATH`]: the peer must be on the machine the hub runs
//! on, which is the machine the window that started it runs on. A browser tab cannot reach it from
//! another host, and the credential in the body is sealed with the installation's master key before
//! the row is written, so the value exists in plaintext only for the length of the call.
//!
//! A save takes effect on the next message: a chat request from the window names `auto`, which the
//! router answers from the store ([`crate::route`]) rather than from the endpoint the process took
//! at start, so a provider saved here is the one the next message uses. Nothing has to be
//! restarted, and the reply lists what is now stored.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and writes the installation's model providers.
pub const PATH: &str = "/providers";

/// The path that asks an endpoint which models it serves.
///
/// It lives on the hub rather than in the window because the window **cannot** hold the key: a
/// credential is sealed with the installation's master key and never read back, so `Fetch models` in
/// Settings sent an empty `Bearer` and answered 401 on a provider whose key was stored and working.
/// The hub can open what it stored; the window can only pass what somebody typed.
pub const MODELS_PATH: &str = "/providers/models";

/// The path that reads and writes the model roles: which model plans, works, and does utility calls.
pub const ROLES_PATH: &str = "/providers/roles";

/// The path that reads and writes one provider's key pool.
pub const KEYS_PATH: &str = "/providers/keys";

/// The path that reads and changes the installation's routing requirement.
pub const REQUIREMENT_PATH: &str = "/providers/requirement";

/// The kind a provider is given when the request does not name one.
///
/// It is what the first-run form writes, and it is the only kind a window can honestly claim: an
/// endpoint at a URL a person typed speaks the OpenAI shape, and claiming `ollama` from a port
/// would be a guess.
pub const DEFAULT_KIND: &str = "openai-compatible";

/// The account the Settings page acts for, or `None` when the hub has no owner yet.
async fn settings_owner(pool: &AnyPool) -> Option<String> {
    aerie_store::bootstrap::current_owner(pool)
        .await
        .ok()
        .map(|owner| owner.user_id.to_string())
}

/// Resolves one provider the Settings page can see, preferring the account's own row over the
/// installation's row of the same name.
async fn settings_provider(pool: &AnyPool, name: &str) -> Result<aerie_store::providers::Provider> {
    let owner = settings_owner(pool).await;
    aerie_store::providers::resolve(pool, owner.as_deref(), name).await
}

/// What one provider is, as the settings surface draws it.
///
/// There is no credential here and no length: whether one is stored is the whole of what a person
/// can act on, and a page that could show the value would be a page worth stealing.
pub async fn snapshot(pool: &AnyPool) -> Result<serde_json::Value> {
    let owner = settings_owner(pool).await;
    let mut providers = aerie_store::providers::list(pool, owner.as_deref()).await?;
    // A provider the command line added is owned by the acting account; the installation's own row
    // has no owner. One name should draw one row, and the account's own row wins over an older
    // installation row with the same name.
    providers.sort_by(|left, right| {
        left.name.cmp(&right.name).then_with(|| {
            left.owner_user_id
                .is_none()
                .cmp(&right.owner_user_id.is_none())
        })
    });
    providers.dedup_by(|later, earlier| later.name == earlier.name);
    let chosen = aerie_store::settings::provider_choice(pool).await?;
    let chosen_row = (!chosen.is_empty())
        .then(|| {
            providers
                .iter()
                .find(|provider| provider.name == chosen && provider.enabled)
                .map(|provider| provider.name.clone())
        })
        .flatten();
    let active = match chosen_row {
        Some(name) => Some(name),
        None => aerie_store::providers::active(pool)
            .await?
            .map(|provider| provider.name),
    };
    let mut rows = Vec::with_capacity(providers.len());
    for provider in providers {
        // A provider with no sealed credential is a real one: a local endpoint serves without a
        // key, so absent and unreadable are told apart by the empty string.
        let sealed = aerie_store::providers::sealed_credential_of(pool, &provider.id)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        // Names only. A header value is often a second credential, and this answer is drawn on a
        // page; the value is sealed and never leaves the hub.
        let headers = aerie_store::provider_headers::list(pool, &provider.id)
            .await
            .unwrap_or_default();
        let model_reasoning: Vec<serde_json::Value> = aerie_store::provider_model_reasoning::list(
            pool,
            &provider.id,
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|record| {
            serde_json::json!({
                "model": record.model,
                "levels": record.levels.iter().map(|level| level.as_str()).collect::<Vec<_>>(),
                "default_level": record.default_level.as_str(),
                "mandatory": record.mandatory,
                "tool_levels": record.tool_levels.map(|levels| {
                    levels.iter().map(|level| level.as_str()).collect::<Vec<_>>()
                }),
                "source": record.source.as_str(),
            })
        })
        .collect();
        // The stored prices travel with the provider so opening Settings can show what each model
        // costs without asking the endpoint again. An unpriced model simply has no row here.
        let mut prices = Vec::new();
        for model in &provider.models {
            if let Ok(Some(price)) = aerie_store::prices::price_of(pool, &provider.id, model).await
            {
                prices.push(serde_json::json!({
                    "model": model,
                    "input_micros_per_million": price.input_micros_per_million,
                    "output_micros_per_million": price.output_micros_per_million,
                    "discount_percent": price.discount_percent,
                    "free": price.free,
                }));
            }
        }
        rows.push(serde_json::json!({
            "name": provider.name,
            "kind": provider.kind.as_str(),
            "reasoning": provider.reasoning.as_str(),
            "base_url": provider.base_url,
            "models": provider.models,
            "enabled": provider.enabled,
            "has_key": !sealed.is_empty(),
            "headers": headers,
            "model_reasoning": model_reasoning,
            "prices": prices,
            // The one this installation answers with, so a window opening afresh can show what is
            // configured rather than an empty form that looks like nothing was saved.
            "active": active.as_deref() == Some(provider.name.as_str()),
        }));
    }
    Ok(serde_json::json!({
        "providers": rows,
        "active": active,
        "presets": presets_json(),
        "roles": roles_json(pool).await?,
        "requirement": aerie_store::settings::requirement(pool).await?.to_json(),
    }))
}

/// The presets a person can start from. A preset fills the form and writes nothing.
fn presets_json() -> serde_json::Value {
    serde_json::Value::Array(
        aerie_store::providers::PRESETS
            .iter()
            .map(|preset| {
                serde_json::json!({
                    "name": preset.name,
                    "kind": preset.kind.as_str(),
                    "reasoning": preset.reasoning.as_str(),
                    "base_url": preset.base_url,
                    "needs_key": preset.needs_key,
                })
            })
            .collect(),
    )
}

/// The model roles, with the unset ones present as `null` so a form can clear a role as well as set
/// one.
async fn roles_json(pool: &AnyPool) -> Result<serde_json::Value> {
    let chosen = aerie_store::model_roles::list(pool).await?;
    let rows: Vec<serde_json::Value> = aerie_store::model_roles::Role::ALL
        .into_iter()
        .map(|role| {
            let assignment = chosen.iter().find(|assignment| assignment.role == role);
            serde_json::json!({
                "role": role.as_str(),
                "provider": assignment.map(|assignment| assignment.provider.clone()),
                "model": assignment.map(|assignment| assignment.model.clone()),
            })
        })
        .collect();
    Ok(serde_json::Value::Array(rows))
}

/// One model-role change, as the window sends it: set a role, or clear it by naming neither a
/// provider nor a model.
#[derive(serde::Deserialize)]
struct RoleRequest {
    role: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    model: String,
}

/// Reads one query value from a request target.
fn key_query<'a>(target: &'a str, name: &str) -> Option<&'a str> {
    target.split_once('?').and_then(|(_, query)| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name && !value.is_empty()).then_some(value)
        })
    })
}

/// The one word a person reads for a key's state, in the order the router skips it.
fn key_status(
    key: &aerie_store::provider_keys::Key,
    used: &aerie_store::provider_keys::Used,
    spent_month: i64,
    now: i64,
) -> &'static str {
    if !key.enabled {
        "disabled"
    } else if key.quarantined_until.is_some_and(|until| until > now) {
        "quarantined"
    } else if key.tokens_per_day > 0 && used.tokens() >= key.tokens_per_day {
        "daily_cap"
    } else if key.micros_per_month > 0 && spent_month >= key.micros_per_month {
        "monthly_cap"
    } else {
        "healthy"
    }
}

/// Writes one audit row for a key change. A failure is logged, never returned: the key already
/// changed, and a person reading the panel should not be told the change failed.
async fn audit_key(pool: &sqlx::AnyPool, action: &str, detail: serde_json::Value) {
    let Ok(owner) = aerie_store::bootstrap::current_owner(pool).await else {
        return;
    };
    if let Err(error) = aerie_store::append_audit(
        pool,
        Some(&owner.user_id.to_string()),
        None,
        action,
        &detail,
    )
    .await
    {
        tracing::warn!(%error, %action, "cannot audit a provider key change");
    }
}

/// Reads one key with its caps, today's usage, and the per-model split. No credential is read.
async fn key_row(
    pool: &sqlx::AnyPool,
    key: &aerie_store::provider_keys::Key,
    day: &str,
    month: &str,
    now: i64,
    next_id: Option<&str>,
) -> Result<serde_json::Value> {
    let used = aerie_store::provider_keys::used(pool, &key.id, day).await?;
    let spent = aerie_store::provider_keys::spent_month(pool, &key.id, month).await?;
    let models = aerie_store::provider_keys::by_model(pool, &key.id, day).await?;
    Ok(serde_json::json!({
        "id": key.id,
        "label": key.label,
        "enabled": key.enabled,
        "tokens_per_day": key.tokens_per_day,
        "micros_per_month": key.micros_per_month,
        "requests_per_minute": key.requests_per_minute,
        "quarantined_until": key.quarantined_until,
        "last_error": key.last_error,
        "last_used_at": key.last_used_at,
        "today": {
            "calls": used.calls,
            "input_tokens": used.input_tokens,
            "output_tokens": used.output_tokens,
            "tokens": used.tokens(),
            "cost_micros": used.cost_micros,
            "unpriced": used.calls > 0 && used.cost_micros == 0,
        },
        "month_cost_micros": spent,
        "models": models.iter().map(|model| serde_json::json!({
            "model": model.model,
            "calls": model.calls,
            "input_tokens": model.input_tokens,
            "output_tokens": model.output_tokens,
            "cost_micros": model.cost_micros,
        })).collect::<Vec<_>>(),
        "status": key_status(key, &used, spent, now),
        "next": next_id == Some(key.id.as_str()),
    }))
}

/// Reads one provider's key pool.
async fn read_keys(pool: &sqlx::AnyPool, provider_name: &str) -> Result<Answer> {
    if provider_name.is_empty() {
        return Err(AerieError::Invalid(
            "the key pool names a provider".to_owned(),
        ));
    }
    let day = crate::cli::utc_day(aerie_core::now_unix());
    let month = day.chars().take(7).collect::<String>();
    let now = aerie_core::now_unix();
    let provider = settings_provider(pool, provider_name).await?;
    let keys = aerie_store::provider_keys::list(pool, &provider.id).await?;
    let next = aerie_store::provider_keys::next(pool, &provider.id, &day, now).await?;
    let next_id = next.as_ref().map(|key| key.id.as_str());
    let mut rows = Vec::with_capacity(keys.len());
    for key in &keys {
        rows.push(key_row(pool, key, &day, &month, now, next_id).await?);
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "provider": provider.name,
            "provider_key_in_use": keys.is_empty(),
            "next_key_id": next_id,
            "keys": rows,
        }),
    })
}

/// Quarantines a key when a test's refusal is the provider rejecting its credential.
async fn quarantine_refusal(pool: &sqlx::AnyPool, id: &str, message: &str) {
    let reason = if message.contains("401") {
        "401"
    } else if message.contains("403") {
        "403"
    } else if message.contains("429") {
        "429"
    } else {
        return;
    };
    let seconds = if reason == "429" { 300 } else { 3_600 };
    let _ = aerie_store::provider_keys::quarantine(pool, id, seconds, reason).await;
}

/// Reads or changes one provider's key pool.
///
/// The read never returns a credential. A write is loopback-owner only at the api layer, and an add
/// seals the value before the row is written.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed body or an unknown action, and the store's refusal
/// when the provider or key is missing.
pub async fn keys(
    pool: &sqlx::AnyPool,
    data_dir: &std::path::Path,
    method: &str,
    target: &str,
    body: &[u8],
) -> Result<Answer> {
    let name = key_query(target, "provider").unwrap_or_default();
    if method == "GET" {
        return read_keys(pool, name).await;
    }
    let request: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| AerieError::Invalid("the body is not a key action".to_owned()))?;
    let action = request["action"].as_str().unwrap_or_default();
    let name = request["provider"].as_str().unwrap_or_default();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "a key action names a provider".to_owned(),
        ));
    }
    let provider = settings_provider(pool, name).await?;
    let answer = apply_key_action(pool, data_dir, &provider, action, &request).await?;
    if let Some(answer) = answer {
        return Ok(answer);
    }
    read_keys(pool, name).await
}

/// Applies one key action. The test action returns the refreshed pool with its result attached.
async fn apply_key_action(
    pool: &sqlx::AnyPool,
    data_dir: &std::path::Path,
    provider: &aerie_store::providers::Provider,
    action: &str,
    request: &serde_json::Value,
) -> Result<Option<Answer>> {
    let id = request["id"].as_str().unwrap_or_default();
    match action {
        "add" => add_key(pool, data_dir, provider, request).await?,
        "enable" | "disable" => {
            set_key_enabled(pool, provider, id, action == "enable").await?;
        }
        "clear" => clear_key(pool, provider, id).await?,
        "pause" => pause_key(pool, provider, id, request).await?,
        "remove" => remove_key(pool, provider, id).await?,
        "set_rate" => set_key_rate(pool, provider, id, request).await?,
        "set_caps" => set_key_caps(pool, provider, id, request).await?,
        "test" => return Ok(Some(test_key(pool, data_dir, provider, id, request).await?)),
        other => {
            return Err(AerieError::Invalid(format!(
                "the key action {other:?} is not add, enable, disable, clear, pause, remove, \
                 set_caps, set_rate, or test"
            )));
        }
    }
    Ok(None)
}

/// Seals a new credential, writes it, and applies its optional rate.
async fn add_key(
    pool: &sqlx::AnyPool,
    data_dir: &std::path::Path,
    provider: &aerie_store::providers::Provider,
    request: &serde_json::Value,
) -> Result<()> {
    let credential = request["credential"].as_str().unwrap_or_default();
    if credential.is_empty() {
        return Err(AerieError::Invalid("a key needs a credential".to_owned()));
    }
    let sealed = crate::secrets::sealer_for(pool, data_dir)
        .await?
        .seal(credential)?;
    let key = aerie_store::provider_keys::add(
        pool,
        &provider.id,
        request["label"].as_str().unwrap_or_default(),
        &sealed,
        request["tokens_per_day"].as_i64().unwrap_or(0),
        request["micros_per_month"].as_i64().unwrap_or(0),
    )
    .await?;
    let rate = request["requests_per_minute"].as_i64().unwrap_or(0);
    if rate > 0 {
        aerie_store::provider_keys::set_rate_limit(pool, &key.id, rate).await?;
    }
    audit_key(
        pool,
        "provider.key.add",
        serde_json::json!({"provider": provider.name, "label": key.label, "id": key.id}),
    )
    .await;
    Ok(())
}

/// Turns one key on or off.
async fn set_key_enabled(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    enabled: bool,
) -> Result<()> {
    aerie_store::provider_keys::set_enabled(pool, id, enabled).await?;
    let action = if enabled { "enable" } else { "disable" };
    audit_key(
        pool,
        &format!("provider.key.{action}"),
        serde_json::json!({"provider": provider.name, "id": id}),
    )
    .await;
    Ok(())
}

/// Lifts one key's quarantine.
async fn clear_key(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
) -> Result<()> {
    aerie_store::provider_keys::clear_quarantine(pool, id).await?;
    audit_key(
        pool,
        "provider.key.clear",
        serde_json::json!({"provider": provider.name, "id": id}),
    )
    .await;
    Ok(())
}

/// Takes one key out of the pool for a stated time and reason.
async fn pause_key(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    request: &serde_json::Value,
) -> Result<()> {
    let seconds = request["seconds"].as_i64().unwrap_or(900).max(1);
    let reason = request["reason"].as_str().unwrap_or("paused by you");
    aerie_store::provider_keys::quarantine(pool, id, seconds, reason).await?;
    audit_key(
        pool,
        "provider.key.pause",
        serde_json::json!({"provider": provider.name, "id": id, "seconds": seconds}),
    )
    .await;
    Ok(())
}

/// Deletes one key row, keeping its usage history.
async fn remove_key(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
) -> Result<()> {
    aerie_store::provider_keys::remove(pool, id).await?;
    audit_key(
        pool,
        "provider.key.remove",
        serde_json::json!({"provider": provider.name, "id": id}),
    )
    .await;
    Ok(())
}

/// Changes one key's rolling request rate.
async fn set_key_rate(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    request: &serde_json::Value,
) -> Result<()> {
    aerie_store::provider_keys::set_rate_limit(
        pool,
        id,
        request["requests_per_minute"].as_i64().unwrap_or(0),
    )
    .await?;
    audit_key(
        pool,
        "provider.key.rate",
        serde_json::json!({"provider": provider.name, "id": id}),
    )
    .await;
    Ok(())
}

/// Changes one key's daily and monthly caps.
async fn set_key_caps(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    request: &serde_json::Value,
) -> Result<()> {
    aerie_store::provider_keys::set_caps(
        pool,
        id,
        request["tokens_per_day"].as_i64().unwrap_or(0),
        request["micros_per_month"].as_i64().unwrap_or(0),
    )
    .await?;
    audit_key(
        pool,
        "provider.key.caps",
        serde_json::json!({"provider": provider.name, "id": id}),
    )
    .await;
    Ok(())
}

/// Tests one key against its provider, falling back to a one-token completion.
async fn test_key(
    pool: &sqlx::AnyPool,
    data_dir: &std::path::Path,
    provider: &aerie_store::providers::Provider,
    id: &str,
    request: &serde_json::Value,
) -> Result<Answer> {
    let key = aerie_store::provider_keys::get(pool, id).await?;
    if key.provider_id != provider.id {
        return Err(AerieError::Invalid(
            "the key does not belong to that provider".to_owned(),
        ));
    }
    let sealed = aerie_store::provider_keys::sealed_credential(pool, id).await?;
    let credential = crate::secrets::sealer_for(pool, data_dir)
        .await?
        .open(&sealed)?
        .expose()
        .to_owned();
    let (ok, message, models) = probe_key(pool, provider, id, &credential).await;
    audit_key(
        pool,
        "provider.key.test",
        serde_json::json!({"provider": provider.name, "id": id, "ok": ok}),
    )
    .await;
    let name = request["provider"].as_str().unwrap_or_default();
    let mut answer = read_keys(pool, name).await?;
    if let Some(object) = answer.body.as_object_mut() {
        object.insert(
            "test".to_owned(),
            serde_json::json!({"ok": ok, "label": key.label, "models": models, "message": message}),
        );
    }
    Ok(answer)
}

/// Asks the provider's model list, or one minimal completion when the list route is absent.
async fn probe_key(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    credential: &str,
) -> (bool, String, i64) {
    match crate::provider::models_at(&provider.base_url, credential).await {
        Ok(models) => (
            true,
            format!(
                "{} answered and lists {} models",
                provider.name,
                models.len()
            ),
            models.len() as i64,
        ),
        Err(error) => {
            let text = error.message().to_owned();
            if !text.contains("answered 404") && !text.contains("answered 405") {
                quarantine_refusal(pool, id, &text).await;
                return (false, text, 0);
            }
            let _ = &text;
            probe_completion(pool, provider, id, credential).await
        }
    }
}

/// One one-token completion, for a server that serves chat but not `/models`.
async fn probe_completion(
    pool: &sqlx::AnyPool,
    provider: &aerie_store::providers::Provider,
    id: &str,
    credential: &str,
) -> (bool, String, i64) {
    let Some(model) = provider.models.first() else {
        return (
            false,
            format!(
                "{} does not list models and has no model configured to test",
                provider.name
            ),
            0,
        );
    };
    match crate::provider::probe_at(&provider.base_url, credential, model).await {
        Ok(()) => (
            true,
            format!(
                "{} does not list models, but answered a one-token completion with {model}",
                provider.name
            ),
            0,
        ),
        Err(probe) => {
            let probe = probe.message().to_owned();
            quarantine_refusal(pool, id, &probe).await;
            (
                false,
                format!(
                    "{} does not list models; the completion test said: {probe}",
                    provider.name
                ),
                0,
            )
        }
    }
}

/// Writes one model role, or clears it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a role the store does not know, and the store's refusal when
/// the provider is missing, disabled, or does not serve the model.
pub async fn update_role(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<RoleRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body needs a role, and a provider and model to set it (or neither to clear it)"
                .to_owned(),
        ));
    };
    let Some(role) = aerie_store::model_roles::Role::parse(&request.role) else {
        return Err(AerieError::Invalid(format!(
            "{} is not a role; use planner, worker, or utility",
            request.role
        )));
    };
    if request.provider.trim().is_empty() && request.model.trim().is_empty() {
        let cleared = aerie_store::model_roles::clear(pool, role).await?;
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({ "role": role.as_str(), "cleared": cleared }),
        });
    }
    let owner = aerie_store::bootstrap::current_owner(pool).await.ok();
    let owner_id = owner.as_ref().map(|owner| owner.user_id.to_string());
    aerie_store::model_roles::set_for(
        pool,
        owner_id.as_deref(),
        role,
        &request.provider,
        &request.model,
    )
    .await?;
    if let Some(owner) = owner {
        let owner_id = owner.user_id.to_string();
        aerie_store::append_audit(
            pool,
            Some(&owner_id),
            None,
            "provider.role",
            &serde_json::json!({
                "role": role.as_str(),
                "provider": request.provider.trim(),
                "model": request.model.trim(),
            }),
        )
        .await?;
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "role": role.as_str(),
            "provider": request.provider.trim(),
            "model": request.model.trim(),
        }),
    })
}

/// The routing requirement in the shape the window reads.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the policy cannot be read.
pub async fn requirement(pool: &AnyPool) -> Result<Answer> {
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "requirement": aerie_store::settings::requirement(pool).await?.to_json(),
        }),
    })
}

/// One routing-requirement change from the window: the latency ceiling, empty for no limit.
#[derive(serde::Deserialize)]
struct RequirementRequest {
    #[serde(default)]
    max_latency: String,
}

/// Changes the installation's latency ceiling and audits it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a latency word outside `fast`, `standard`, `slow`, or empty,
/// and [`AerieError::Storage`] when the policy or its audit row cannot be written.
pub async fn update_requirement(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<RequirementRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body needs a max_latency word: fast, standard, slow, or empty".to_owned(),
        ));
    };
    let word = request.max_latency.trim();
    let max_latency = if word.is_empty() {
        None
    } else {
        Some(aerie_store::model_fit::Latency::parse(word).ok_or_else(|| {
            AerieError::Invalid(format!(
                "{word:?} is not a latency class; use fast, standard, or slow"
            ))
        })?)
    };
    let mut policy = aerie_store::settings::requirement(pool).await?;
    policy.max_latency = max_latency;
    aerie_store::settings::set_requirement(pool, &policy).await?;
    let owner = aerie_store::bootstrap::current_owner(pool).await.ok();
    if let Some(owner) = owner {
        let owner_id = owner.user_id.to_string();
        aerie_store::append_audit(
            pool,
            Some(&owner_id),
            None,
            "provider.requirement",
            &policy.to_json(),
        )
        .await?;
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "max_latency": policy.max_latency.map(aerie_store::model_fit::Latency::as_str),
            "requirement": policy.to_json(),
        }),
    })
}

/// Answers the read: every model provider this installation holds.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Answer> {
    Ok(Answer {
        status: 200,
        body: snapshot(pool).await?,
    })
}

/// Extracts the authority of a base URL, or `None` when it has a forbidden character.
fn url_authority(base_url: &str) -> Option<&str> {
    if base_url
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
        || base_url.contains('\\')
    {
        return None;
    }
    let rest = base_url.trim().split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    Some(authority)
}

/// True when a port tail is a non-empty run of ASCII digits.
fn valid_port_tail(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
}

/// Extracts the host from an authority, validating bracketed IPv6 tails and ports.
fn host_from_authority(authority: &str) -> Option<&str> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (inside, remainder) = after_bracket.split_once(']')?;
        if !remainder.is_empty() {
            let port = remainder.strip_prefix(':')?;
            if !valid_port_tail(port) {
                return None;
            }
        }
        return Some(inside);
    }
    if let Some((host, port)) = authority.split_once(':') {
        return valid_port_tail(port).then_some(host);
    }
    Some(authority)
}

/// Normalizes one host: strips a trailing dot, canonicalizes IP literals, lower-cases names.
fn normalize_url_host(host: &str) -> Option<String> {
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    if let Ok(address) = host.parse::<std::net::Ipv6Addr>() {
        return Some(format!("ipv6:{}", std::net::IpAddr::V6(address)));
    }
    if let Ok(address) = host.parse::<std::net::Ipv4Addr>() {
        return Some(format!("ipv4:{address}"));
    }
    Some(format!("name:{}", host.to_ascii_lowercase()))
}

/// Returns the parsed host of a base URL, normalized for comparison.
///
/// The comparison ignores the scheme, port, path, query and fragment; host names are compared
/// case-insensitively and IPv6 literals are parsed so compressed and expanded spellings match. A
/// URL with userinfo, a backslash, whitespace or a control character has no host and is never
/// considered the same host.
fn url_host(base_url: &str) -> Option<String> {
    normalize_url_host(host_from_authority(url_authority(base_url)?)?)
}

/// True when two base URLs name the same host, whatever their scheme, port or path.
fn same_host(left: &str, right: &str) -> bool {
    match (url_host(left), url_host(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// True when a stored `https` base URL is downgraded to plaintext `http` on the same host.
fn scheme_downgraded(previous: &str, next: &str) -> bool {
    let scheme = |url: &str| {
        url.trim()
            .split_once("://")
            .map(|(scheme, _)| scheme.to_ascii_lowercase())
    };
    matches!((scheme(previous), scheme(next)), (Some(previous), Some(next)) if previous == "https" && next == "http")
}

/// One edit, as the window sends it.
///
/// `api_key` is empty for "keep the key that is stored". That is what lets a person fix the model
/// list or move an endpoint on the same host without having to have the key to hand, and it is why
/// the value is not `Option`: an empty string is the window's way of saying it typed nothing. A
/// move to a different host requires the key again, because a stored credential must not follow a
/// silent repoint (ADR 0070).
#[derive(serde::Deserialize)]
struct Request {
    name: String,
    #[serde(default)]
    kind: String,
    /// The reasoning dialect the provider reads. An older body that names none keeps the shape every
    /// earlier request sent.
    #[serde(default = "default_reasoning")]
    reasoning: String,
    base_url: String,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    api_key: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
    /// Extra headers, as name to value. Absent or empty keeps the headers that are stored on a
    /// same-host edit; a host change clears them unless the request names a new set, because a
    /// header is often a second credential and must not travel to a new host.
    #[serde(default)]
    headers: std::collections::BTreeMap<String, String>,
}

/// A provider is enabled unless the request says otherwise.
const fn default_enabled() -> bool {
    true
}

/// The reasoning dialect of a body that names none: the top-level key every earlier request sent.
fn default_reasoning() -> String {
    "openai".to_owned()
}

/// Trims the model names and drops empty entries.
fn clean_models(models: &[String]) -> Vec<String> {
    models
        .iter()
        .map(|model| model.trim().to_owned())
        .filter(|model| !model.is_empty())
        .collect()
}

/// Validates the provider name, address and model list, and requires a parsed host.
fn validate_provider_target(name: &str, base_url: &str, models: &[String]) -> Result<()> {
    aerie_store::providers::validate(name, base_url, models)?;
    if url_host(base_url).is_none() {
        return Err(AerieError::Invalid(
            "the provider base URL has no usable host".to_owned(),
        ));
    }
    Ok(())
}

/// Resolves the row an edit names, preferring the account's own row over the installation's.
async fn find_existing_provider(
    pool: &AnyPool,
    name: &str,
) -> Result<Option<aerie_store::providers::Provider>> {
    let owner = settings_owner(pool).await;
    let stored = aerie_store::providers::list(pool, owner.as_deref()).await?;
    // A provider the command line added is owned by the acting account; editing it from Settings
    // must change that row, not create or edit a second installation row with the same name.
    Ok(stored
        .iter()
        .find(|provider| provider.name == name && provider.owner_user_id.is_some())
        .or_else(|| stored.iter().find(|provider| provider.name == name))
        .cloned())
}

/// Reads the sealed key an edit would replace, or the empty string when there is none.
async fn sealed_credential_before(
    pool: &AnyPool,
    existing: Option<&aerie_store::providers::Provider>,
) -> String {
    let Some(provider) = existing else {
        return String::new();
    };
    aerie_store::providers::sealed_credential_of(pool, &provider.id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// True when an edit moves the provider to another host or downgrades https to http.
fn provider_host_moved(
    existing: Option<&aerie_store::providers::Provider>,
    base_url: &str,
) -> bool {
    existing.is_some_and(|provider| {
        !same_host(&provider.base_url, base_url) || scheme_downgraded(&provider.base_url, base_url)
    })
}

/// Refuses a host move that names no new key while a stored key exists.
fn refuse_host_move(host_moved: bool, typed: &str, sealed_before: &str) -> Result<()> {
    if host_moved && typed.is_empty() && !sealed_before.is_empty() {
        return Err(AerieError::Invalid(
            "moving a provider to a different host needs its API key again; the stored key is not \
             sent to a new host"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The key the edit would leave behind, for the config validation before anything is written.
async fn key_after_edit(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    typed: &str,
    sealed_before: &str,
) -> Result<String> {
    if !typed.is_empty() {
        return Ok(typed.to_owned());
    }
    if sealed_before.is_empty() {
        return Ok(String::new());
    }
    Ok(crate::secrets::sealer_for(pool, data_dir)
        .await?
        .open(sealed_before)?
        .expose()
        .to_owned())
}

/// Runs the same config rule the first-run form runs on the state an edit would leave.
fn validate_edit(
    base_url: &str,
    key_after: String,
    reasoning: aerie_store::providers::ReasoningDialect,
    models: &[String],
    headers: &std::collections::BTreeMap<String, String>,
) -> Result<()> {
    aerie_llm::Config {
        base_url: base_url.to_owned(),
        api_key: aerie_llm::SecretKey::new(key_after),
        model: models
            .first()
            .cloned()
            .unwrap_or_else(|| "unset".to_owned()),
        reasoning_effort: None,
        reasoning_dialect: client_dialect(reasoning),
        tools: Vec::new(),
        headers: headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
    }
    .validate()
}

/// Seals a typed key, or keeps the stored one when no key was typed.
async fn seal_typed_key(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    typed: &str,
) -> Result<Option<String>> {
    if typed.is_empty() {
        // `None` keeps the stored value: an edit that names no key must not silently drop one.
        return Ok(None);
    }
    Ok(Some(
        crate::secrets::sealer_for(pool, data_dir)
            .await?
            .seal(typed)?,
    ))
}

/// Writes the new or existing provider row.
#[allow(clippy::too_many_arguments)]
async fn upsert_provider(
    pool: &AnyPool,
    existing: Option<&aerie_store::providers::Provider>,
    kind: &str,
    name: &str,
    reasoning: aerie_store::providers::ReasoningDialect,
    base_url: &str,
    sealed: Option<&str>,
    models: &[String],
) -> Result<()> {
    match existing {
        Some(provider) => {
            aerie_store::providers::update(
                pool,
                provider.owner_user_id.as_deref(),
                name,
                reasoning,
                base_url,
                sealed,
                models,
            )
            .await?;
        }
        None => {
            let kind = read_kind(kind)?;
            aerie_store::providers::add(
                pool,
                None,
                name,
                kind,
                reasoning,
                base_url,
                sealed.unwrap_or_default(),
                models,
            )
            .await?;
        }
    }
    Ok(())
}

/// Replaces or clears the stored provider headers for one edit.
async fn save_provider_headers(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    name: &str,
    headers: &std::collections::BTreeMap<String, String>,
    host_moved: bool,
) -> Result<()> {
    if headers.is_empty() && !host_moved {
        return Ok(());
    }
    let provider = settings_provider(pool, name).await?;
    if headers.is_empty() {
        // A host move clears the old host's headers unless the request names a new set.
        aerie_store::provider_headers::clear(pool, &provider.id).await?;
        return Ok(());
    }
    let sealer = crate::secrets::sealer_for(pool, data_dir).await?;
    let mut sealed = Vec::with_capacity(headers.len());
    for (header, value) in headers {
        sealed.push((header.clone(), sealer.seal(value)?));
    }
    aerie_store::provider_headers::replace(pool, &provider.id, &sealed).await?;
    Ok(())
}

/// Writes one provider: a new row, or the one already named.
///
/// Every refusal that does not need a write happens first, including the chat path's own rule that
/// a remote endpoint needs a key. A person who saves a URL and then finds the hub failing is the
/// shape of defect this ordering exists to prevent: the sentence comes back in the window instead.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not one provider, when the name, address, or
/// model list is not one the store accepts, and when the key that would be left behind is not one
/// the chat path can use.
pub async fn update(pool: &AnyPool, data_dir: &std::path::Path, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a provider: it needs a name and a base URL".to_owned(),
        ));
    };
    let name = request.name.trim().to_owned();
    let models = clean_models(&request.models);
    // One stored shape: the base is what the client appends to, not the URL its documentation shows
    // for one request.
    let base_url = aerie_store::providers::clean_base_url(&request.base_url);
    let reasoning = read_reasoning(&request.reasoning)?;
    validate_provider_target(&name, &base_url, &models)?;
    let existing = find_existing_provider(pool, &name).await?;
    let typed = request.api_key.trim();
    let sealed_before = sealed_credential_before(pool, existing.as_ref()).await;
    let host_moved = provider_host_moved(existing.as_ref(), &base_url);
    refuse_host_move(host_moved, typed, &sealed_before)?;
    let key_after = key_after_edit(pool, data_dir, typed, &sealed_before).await?;
    validate_edit(&base_url, key_after, reasoning, &models, &request.headers)?;
    let sealed = seal_typed_key(pool, data_dir, typed).await?;
    upsert_provider(
        pool,
        existing.as_ref(),
        &request.kind,
        &name,
        reasoning,
        &base_url,
        sealed.as_deref(),
        &models,
    )
    .await?;
    let row_owner = existing
        .as_ref()
        .and_then(|provider| provider.owner_user_id.as_deref());
    aerie_store::providers::set_enabled(pool, row_owner, &name, request.enabled).await?;
    save_provider_headers(pool, data_dir, &name, &request.headers, host_moved).await?;
    // Saving a provider is choosing it: the one a person just configured is the one that answers.
    // A provider saved disabled is not a choice, so it clears the choice rather than shadowing it.
    aerie_store::settings::set_provider(pool, if request.enabled { &name } else { "" }).await?;
    Ok(Answer {
        status: 200,
        body: snapshot(pool).await?,
    })
}

/// Reads the kind a request named, or the one a window writes when it names none.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a kind the schema does not hold.
/// Reads the reasoning dialect a request named.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a dialect the schema does not hold, rather than guessing.
fn read_reasoning(text: &str) -> Result<aerie_store::providers::ReasoningDialect> {
    let text = text.trim();
    aerie_store::providers::ReasoningDialect::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a reasoning dialect; use {}",
            aerie_store::providers::ReasoningDialect::names()
        ))
    })
}

/// The client's own copy of a stored dialect.
pub fn client_dialect(
    dialect: aerie_store::providers::ReasoningDialect,
) -> aerie_llm::ReasoningDialect {
    match dialect {
        aerie_store::providers::ReasoningDialect::OpenAi => aerie_llm::ReasoningDialect::OpenAi,
        aerie_store::providers::ReasoningDialect::OpenRouter => {
            aerie_llm::ReasoningDialect::OpenRouter
        }
        aerie_store::providers::ReasoningDialect::Omitted => aerie_llm::ReasoningDialect::Omitted,
    }
}

fn read_kind(text: &str) -> Result<aerie_store::providers::Kind> {
    let text = if text.trim().is_empty() {
        DEFAULT_KIND
    } else {
        text.trim()
    };
    aerie_store::providers::Kind::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a provider kind; use {}",
            aerie_store::providers::Kind::names()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (aerie_store::Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = aerie_store::Store::open(&dir.path().join("hub.db"))
            .await
            .unwrap();
        // The key a credential is sealed with. An installation makes one at start (ADR 0033); a
        // test makes one here, because a hub that invented a key would orphan what it holds.
        aerie_store::secret_store::MasterKey::from_bytes([41u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        (store, dir)
    }

    fn body(name: &str, base_url: &str, key: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "name": name,
            "base_url": base_url,
            "models": ["model-a"],
            "api_key": key,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_saved_provider_is_what_the_read_shows_and_it_never_shows_the_key() {
        let (store, dir) = store().await;
        let answer = update(
            store.pool(),
            dir.path(),
            &body("default", "https://example.test/v1", "sk-secret"),
        )
        .await
        .unwrap();
        let providers = &answer.body["providers"];
        assert_eq!(providers[0]["name"], "default");
        assert_eq!(
            providers[0]["reasoning"],
            serde_json::json!("openai"),
            "a body that names none keeps the shape every earlier request sent"
        );
        assert_eq!(providers[0]["has_key"], serde_json::json!(true));
        // The page gets a boolean and never the value it stands for.
        assert!(!answer.body.to_string().contains("sk-secret"));
        // And the stored row is sealed, not the plaintext.
        let sealed = aerie_store::providers::sealed_credential(store.pool(), None, "default")
            .await
            .unwrap()
            .unwrap();
        assert!(!sealed.contains("sk-secret"));
    }

    #[tokio::test]
    async fn an_owner_provider_added_by_the_cli_is_listed_and_edited_by_settings() {
        // The command line adds a provider owned by the acting account, while setup adds the
        // installation's. Settings must show both and edit the row that is actually there, rather
        // than saying "No provider yet" while chat uses it.
        let (store, dir) = store().await;
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner_id = owner.user_id.to_string();
        let id = aerie_store::providers::add(
            store.pool(),
            Some(&owner_id),
            "cli",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "http://127.0.0.1:11434/v1",
            "",
            &["model-a".to_owned()],
        )
        .await
        .unwrap();

        let listed = snapshot(store.pool()).await.unwrap();
        assert_eq!(listed["providers"].as_array().unwrap().len(), 1);
        assert_eq!(listed["providers"][0]["name"], "cli");
        assert_eq!(
            listed["providers"][0]["base_url"],
            "http://127.0.0.1:11434/v1"
        );

        aerie_store::settings::set_provider(store.pool(), "cli")
            .await
            .unwrap();
        let listed = snapshot(store.pool()).await.unwrap();
        assert_eq!(listed["providers"][0]["active"], true);

        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "cli",
                "base_url": "http://127.0.0.1:8000/v1",
                "models": ["model-b"],
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let rows = aerie_store::providers::all(store.pool()).await.unwrap();
        assert_eq!(rows.len(), 1, "the edit did not create a second row");
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].owner_user_id.as_deref(), Some(owner_id.as_str()));
        assert_eq!(rows[0].base_url, "http://127.0.0.1:8000/v1");
        assert_eq!(rows[0].models, vec!["model-b".to_owned()]);

        update_role(
            store.pool(),
            &serde_json::to_vec(&serde_json::json!({
                "role": "planner",
                "provider": "cli",
                "model": "model-b",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let keys = read_keys(store.pool(), "cli").await.unwrap();
        assert_eq!(keys.status, 200);
        store.close().await;
    }

    #[tokio::test]
    async fn the_latency_requirement_is_read_changed_cleared_and_refused() {
        let (store, _dir) = store().await;
        let initial = requirement(store.pool()).await.unwrap();
        assert_eq!(
            initial.body["requirement"]["max_latency"],
            serde_json::Value::Null
        );
        let changed = update_requirement(store.pool(), br#"{"max_latency":"fast"}"#)
            .await
            .unwrap();
        assert_eq!(changed.body["max_latency"], "fast");
        assert_eq!(changed.body["requirement"]["max_latency"], "fast");
        let listed = list(store.pool()).await.unwrap();
        assert_eq!(listed.body["requirement"]["max_latency"], "fast");
        let refused = update_requirement(store.pool(), br#"{"max_latency":"sloth"}"#)
            .await
            .expect_err("an unknown class was accepted");
        assert!(
            refused.message().contains("not a latency class"),
            "{refused}"
        );
        assert!(
            update_requirement(store.pool(), b"not json").await.is_err(),
            "a malformed body was accepted"
        );
        let cleared = update_requirement(store.pool(), br#"{"max_latency":""}"#)
            .await
            .unwrap();
        assert_eq!(cleared.body["max_latency"], serde_json::Value::Null);
        store.close().await;
    }

    #[tokio::test]
    async fn a_saved_provider_carries_its_reasoning_dialect_and_an_unknown_one_is_refused() {
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({
            "name": "router",
            "reasoning": "openrouter",
            "base_url": "https://openrouter.ai/api/v1",
            "models": ["model-a"],
            "api_key": "sk-secret",
        }))
        .unwrap();
        let answer = update(store.pool(), dir.path(), &body).await.unwrap();
        assert_eq!(
            answer.body["providers"][0]["reasoning"],
            serde_json::json!("openrouter"),
            "the read carries the dialect that was saved"
        );
        assert_eq!(
            answer.body["presets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|preset| preset["name"] == "OpenRouter")
                .unwrap()["reasoning"],
            serde_json::json!("openrouter"),
            "the preset names the dialect it fills"
        );
        let stored = aerie_store::providers::resolve(store.pool(), None, "router")
            .await
            .unwrap();
        assert_eq!(
            stored.reasoning,
            aerie_store::providers::ReasoningDialect::OpenRouter
        );

        // A typo is refused with the three names, and the row keeps the value it had.
        let typo = serde_json::to_vec(&serde_json::json!({
            "name": "router",
            "reasoning": "openrouter-effort",
            "base_url": "https://openrouter.ai/api/v1",
            "models": ["model-a"],
        }))
        .unwrap();
        let refused = update(store.pool(), dir.path(), &typo)
            .await
            .expect_err("an unknown dialect was accepted");
        assert!(
            refused.message().contains("openai, openrouter, omitted"),
            "{refused}"
        );
        let stored = aerie_store::providers::resolve(store.pool(), None, "router")
            .await
            .unwrap();
        assert_eq!(
            stored.reasoning,
            aerie_store::providers::ReasoningDialect::OpenRouter,
            "a refused save changed the row"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_extra_header_is_named_never_shown_and_kept_when_an_edit_names_none() {
        let (store, dir) = store().await;
        let with_headers = serde_json::to_vec(&serde_json::json!({
            "name": "azure",
            "base_url": "https://azure.test/v1",
            "models": ["deployment"],
            "api_key": "sk-secret",
            "headers": { "api-key": "second-secret" },
        }))
        .unwrap();
        let answer = update(store.pool(), dir.path(), &with_headers)
            .await
            .unwrap();
        assert_eq!(
            answer.body["providers"][0]["headers"],
            serde_json::json!(["api-key"])
        );
        assert!(
            !answer.body.to_string().contains("second-secret"),
            "the answer carried a header value"
        );
        let provider = aerie_store::providers::resolve(store.pool(), None, "azure")
            .await
            .unwrap();
        let sealed = aerie_store::provider_headers::sealed(store.pool(), &provider.id)
            .await
            .unwrap();
        assert!(
            !sealed[0].1.contains("second-secret"),
            "the row is not sealed"
        );
        let opened = crate::secrets::open_headers(store.pool(), dir.path(), &provider.id)
            .await
            .unwrap();
        assert_eq!(
            opened,
            vec![("api-key".to_owned(), "second-secret".to_owned())]
        );

        // An edit that names no headers keeps the stored one, the same rule the key follows.
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "azure",
                "base_url": "https://azure.test/v1",
                "models": ["deployment"],
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            aerie_store::provider_headers::list(store.pool(), &provider.id)
                .await
                .unwrap(),
            vec!["api-key"]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn discovery_with_no_address_is_refused_and_never_calls_out() {
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({ "base_url": "  " })).unwrap();
        let refused = models(store.pool(), dir.path(), &body)
            .await
            .expect_err("a discovery with no address went out");
        assert!(
            refused.message().contains("base URL"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_discovered_reasoning_object_is_stored_and_a_model_without_one_writes_nothing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let body = serde_json::json!({
                "data": [
                    {"id": "gpt-5.2", "reasoning": {
                        "supported_efforts": ["high", "low", "medium"],
                        "default_effort": "medium"
                    }},
                    {"id": "plain-model"}
                ]
            })
            .to_string();
            let answer = format!(
                "HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.flush().await;
        });

        let (store, dir) = store().await;
        let base_url = format!("http://{address}/v1");
        update(
            store.pool(),
            dir.path(),
            &body("local", &base_url, "sk-local"),
        )
        .await
        .unwrap();
        let answer = models(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "local",
                "base_url": base_url,
                "api_key": "sk-local",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(answer.body["models"].as_array().unwrap().len(), 2);
        let provider = aerie_store::providers::resolve(store.pool(), None, "local")
            .await
            .unwrap();
        let records = aerie_store::provider_model_reasoning::list(store.pool(), &provider.id)
            .await
            .unwrap();
        assert_eq!(
            records.len(),
            1,
            "a model without a reasoning object was written"
        );
        let record = &records[0];
        assert_eq!(record.model, "gpt-5.2");
        assert_eq!(
            record.source,
            aerie_store::provider_model_reasoning::Source::Discovered
        );
        assert_eq!(
            record.levels,
            vec![
                aerie_store::provider_model_reasoning::Level::Low,
                aerie_store::provider_model_reasoning::Level::Medium,
                aerie_store::provider_model_reasoning::Level::High,
            ]
        );
        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn discovery_excludes_decision_models_and_stores_prices_and_capabilities() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let body = serde_json::json!({
                "data": [
                    {
                        "id": "bison-1",
                        "metadata": {
                            "capabilities": {"streaming": false, "task": "decision"},
                            "limits": {"max_output_tokens": 0},
                            "pricing": {"input_per_million": 0.18, "output_per_million": 0.0,
                                        "currency": "USD", "pricing_tbd": false}
                        },
                        "architecture": {"output_modalities": ["decisions"]}
                    },
                    {
                        "id": "qwen4-35b",
                        "metadata": {
                            "capabilities": {"streaming": true, "tools": true, "vision": true},
                            "pricing": {"input_per_million": 0.06, "output_per_million": 0.36,
                                        "currency": "USD", "pricing_tbd": false}
                        },
                        "architecture": {"output_modalities": ["text"]}
                    },
                    {"id": "plain-model"}
                ]
            })
            .to_string();
            let answer = format!(
                "HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.flush().await;
        });

        let (store, dir) = store().await;
        let base_url = format!("http://{address}/v1");
        update(
            store.pool(),
            dir.path(),
            &body("local", &base_url, "sk-local"),
        )
        .await
        .unwrap();
        let answer = models(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "local",
                "base_url": base_url,
                "api_key": "sk-local",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            answer.body["models"],
            serde_json::json!(["qwen4-35b", "plain-model"])
        );
        assert_eq!(
            answer.body["details"][0]["id"],
            serde_json::json!("qwen4-35b")
        );
        assert_eq!(
            answer.body["details"][0]["input_micros_per_million"],
            serde_json::json!(60_000)
        );
        assert_eq!(
            answer.body["details"][0]["output_micros_per_million"],
            serde_json::json!(360_000)
        );
        let provider = aerie_store::providers::resolve(store.pool(), None, "local")
            .await
            .unwrap();
        assert_eq!(
            provider.models,
            vec!["qwen4-35b".to_owned(), "plain-model".to_owned()],
            "fetching models persisted the chat-capable list"
        );
        let listed = snapshot(store.pool()).await.unwrap();
        assert_eq!(
            listed["providers"][0]["prices"][0]["model"],
            serde_json::json!("qwen4-35b")
        );
        assert_eq!(
            listed["providers"][0]["prices"][0]["input_micros_per_million"],
            serde_json::json!(60_000)
        );
        let price = aerie_store::prices::price_of(store.pool(), &provider.id, "qwen4-35b")
            .await
            .unwrap()
            .expect("the discovered price was not stored");
        assert_eq!(price.input_micros_per_million, 60_000);
        assert_eq!(price.output_micros_per_million, 360_000);
        assert_eq!(price.confidence, aerie_store::prices::Confidence::Reported);
        assert_eq!(
            aerie_store::prices::price_of(store.pool(), &provider.id, "bison-1")
                .await
                .unwrap(),
            None,
            "a decision model was priced"
        );
        let traits = aerie_store::model_fit::traits_of(store.pool(), &provider.id, "qwen4-35b")
            .await
            .unwrap()
            .expect("the discovered capabilities were not stored");
        assert!(traits.capabilities.contains(&"tools".to_owned()));
        assert!(traits.capabilities.contains(&"vision".to_owned()));
        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn refreshing_a_saved_provider_removes_decision_models_and_stores_its_prices() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let body = serde_json::json!({
                "data": [
                    {
                        "id": "bison-1",
                        "metadata": {
                            "capabilities": {"streaming": false, "task": "decision"},
                            "architecture": {"output_modalities": ["decisions"]}
                        }
                    },
                    {
                        "id": "qwen4-35b",
                        "metadata": {
                            "capabilities": {"streaming": true, "tools": true},
                            "pricing": {"input_per_million": 0.06, "output_per_million": 0.36,
                                        "currency": "USD", "pricing_tbd": false}
                        },
                        "architecture": {"output_modalities": ["text"]}
                    },
                    {"id": "plain-model"}
                ]
            })
            .to_string();
            let answer = format!(
                "HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.flush().await;
        });

        let (store, dir) = store().await;
        let base_url = format!("http://{address}/v1");
        let saved = serde_json::to_vec(&serde_json::json!({
            "name": "default",
            "base_url": base_url,
            "models": ["bison-1", "qwen4-35b", "plain-model"],
            "api_key": "sk-local",
        }))
        .unwrap();
        update(store.pool(), dir.path(), &saved).await.unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        refresh_provider(store.pool(), dir.path(), &provider)
            .await
            .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert_eq!(
            provider.models,
            vec!["qwen4-35b".to_owned(), "plain-model".to_owned()]
        );
        let price = aerie_store::prices::price_of(store.pool(), &provider.id, "qwen4-35b")
            .await
            .unwrap()
            .expect("the refreshed price was not stored");
        assert_eq!(price.input_micros_per_million, 60_000);
        assert_eq!(price.output_micros_per_million, 360_000);
        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn an_edit_that_names_no_key_keeps_the_one_that_is_stored() {
        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &body("default", "https://example.test/v1", "sk-secret"),
        )
        .await
        .unwrap();
        // A same-host change (different path) keeps the stored key (ADR 0070).
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://example.test/v2",
                "models": ["model-b"],
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert_eq!(provider.base_url, "https://example.test/v2");
        assert_eq!(provider.models, vec!["model-b".to_owned()]);
        let sealed = aerie_store::providers::sealed_credential(store.pool(), None, "default")
            .await
            .unwrap()
            .unwrap();
        let opened = crate::secrets::sealer(dir.path())
            .unwrap()
            .open(&sealed)
            .unwrap();
        assert_eq!(opened.expose(), "sk-secret");
    }

    #[test]
    fn the_host_comparison_ignores_scheme_port_path_and_case() {
        assert!(same_host(
            "https://Example.Test/v1",
            "https://example.test:443/other/v2"
        ));
        assert!(same_host(
            "http://127.0.0.1:11434/v1",
            "https://127.0.0.1/v1"
        ));
        assert!(same_host(
            "https://example.test/v1?x=1",
            "https://example.test/v1#fragment"
        ));
        assert!(same_host(
            "https://[::1]:8080/v1",
            "http://[0:0:0:0:0:0:0:1]/v1"
        ));
        assert!(!same_host(
            "https://example.test/v1",
            "https://other.test/v1"
        ));
        assert!(!same_host("https://example.test/v1", "not a url"));
        // Crafted URLs are not a host match at all: userinfo, backslash, whitespace and controls.
        assert!(!same_host(
            "https://user:pass@example.test/v1",
            "https://example.test/v1"
        ));
        assert!(!same_host(
            "https://example.test\\@evil.test/v1",
            "https://example.test/v1"
        ));
        assert!(!same_host(
            "https://example.test /v1",
            "https://example.test/v1"
        ));
        assert!(!same_host(
            "https://example.test\u{7f}/v1",
            "https://example.test/v1"
        ));
        assert!(!same_host("https://[::1].evil.test/v1", "https://[::1]/v1"));
        assert!(!same_host("https://[::1]x/v1", "https://[::1]/v1"));
    }

    #[tokio::test]
    async fn model_discovery_treats_https_to_http_same_host_as_a_host_move() {
        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &body("default", "https://127.0.0.1:11434/v1", "sk-secret"),
        )
        .await
        .unwrap();
        let refused = models(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "http://127.0.0.1:11434/v1",
            }))
            .unwrap(),
        )
        .await
        .expect_err("an https to http downgrade reused the stored key");
        assert!(refused.message().contains("host"), "{refused}");
        // The save path applies the same rule: a scheme downgrade needs the key again.
        let refused = update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "http://127.0.0.1:11434/v1",
                "models": ["model-a"],
            }))
            .unwrap(),
        )
        .await
        .expect_err("an https to http downgrade saved without the key");
        assert!(refused.message().contains("host"), "{refused}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_provider_base_url_with_userinfo_or_a_backslash_is_refused() {
        let (store, dir) = store().await;
        for base_url in [
            "https://user:pass@example.test/v1",
            "https://example.test\\@evil.test/v1",
        ] {
            let refused = update(
                store.pool(),
                dir.path(),
                &body("default", base_url, "sk-secret"),
            )
            .await
            .expect_err("a crafted base URL was accepted");
            assert!(refused.message().contains("host"), "{refused}");
        }
        assert!(
            aerie_store::providers::list(store.pool(), None)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn model_discovery_refuses_a_same_host_scheme_downgrade_with_a_stored_key() {
        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &body("default", "https://example.test/v1", "sk-secret"),
        )
        .await
        .unwrap();
        let refused = models(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "http://example.test/v1",
            }))
            .unwrap(),
        )
        .await
        .expect_err("a same-host scheme downgrade opened the stored key");
        assert!(
            refused.message().contains("plaintext") || refused.message().contains("loopback"),
            "{refused}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn moving_a_provider_to_a_new_host_needs_the_key_again_and_clears_headers() {
        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://example.test/v1",
                "models": ["model-a"],
                "api_key": "sk-secret",
                "headers": { "api-key": "second-secret" },
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();

        // Same host under another spelling, port and path keeps the key and the header.
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://EXAMPLE.test:443/v2",
                "models": ["model-b"],
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let kept = aerie_store::providers::sealed_credential_of(store.pool(), &provider.id)
            .await
            .unwrap()
            .unwrap();
        let opened = crate::secrets::sealer(dir.path())
            .unwrap()
            .open(&kept)
            .unwrap();
        assert_eq!(opened.expose(), "sk-secret");
        assert_eq!(
            aerie_store::provider_headers::list(store.pool(), &provider.id)
                .await
                .unwrap(),
            vec!["api-key"]
        );

        // A different host without the key is refused and changes nothing.
        let refused = update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://other.test/v1",
                "models": ["model-b"],
            }))
            .unwrap(),
        )
        .await
        .expect_err("a stored key followed a host move");
        assert!(refused.message().contains("host"), "{refused}");
        assert!(refused.message().contains("key"), "{refused}");
        let unchanged = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert_eq!(unchanged.base_url, "https://EXAMPLE.test:443/v2");

        // Typing the key again is accepted, and the old host's headers are cleared.
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://other.test/v1",
                "models": ["model-b"],
                "api_key": "sk-new",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let moved = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert_eq!(moved.base_url, "https://other.test/v1");
        let sealed = aerie_store::providers::sealed_credential_of(store.pool(), &provider.id)
            .await
            .unwrap()
            .unwrap();
        let opened = crate::secrets::sealer(dir.path())
            .unwrap()
            .open(&sealed)
            .unwrap();
        assert_eq!(opened.expose(), "sk-new");
        assert!(
            aerie_store::provider_headers::list(store.pool(), &provider.id)
                .await
                .unwrap()
                .is_empty(),
            "the old host's header travelled to the new host"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn model_discovery_does_not_send_a_stored_key_to_another_host() {
        let (store, dir) = store().await;
        // A stored provider on loopback, with a sealed credential.
        update(
            store.pool(),
            dir.path(),
            &body("local", "http://127.0.0.1:11434/v1", "sk-stored"),
        )
        .await
        .unwrap();
        // A different host with no typed key is refused before any outbound request.
        let refused = models(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "local",
                "base_url": "http://localhost:11434/v1",
            }))
            .unwrap(),
        )
        .await
        .expect_err("a stored key followed a discovery to another host");
        assert!(refused.message().contains("host"), "{refused}");

        // A different host with a typed key uses that key.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let recorded = std::sync::Arc::clone(&seen);
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let body = r#"{"data":[{"id":"model-a"}]}"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.flush().await;
        });
        let typed = serde_json::to_vec(&serde_json::json!({
            "name": "local",
            "base_url": format!("http://{address}/v1"),
            "api_key": "sk-typed",
        }))
        .unwrap();
        models(store.pool(), dir.path(), &typed).await.unwrap();
        let request = seen.lock().unwrap().clone();
        assert!(request.contains("Bearer sk-typed"), "{request}");
        assert!(!request.contains("sk-stored"), "{request}");
        server.abort();

        // The same host (a different port here) with no typed key uses the stored key.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let same_host_address = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let recorded = std::sync::Arc::clone(&seen);
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            *recorded.lock().unwrap() = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let body = r#"{"data":[{"id":"model-a"}]}"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.flush().await;
        });
        let same_host = serde_json::to_vec(&serde_json::json!({
            "name": "local",
            "base_url": format!("http://{same_host_address}/v1"),
        }))
        .unwrap();
        models(store.pool(), dir.path(), &same_host).await.unwrap();
        let request = seen.lock().unwrap().clone();
        assert!(request.contains("Bearer sk-stored"), "{request}");
        server.abort();
        store.close().await;
    }

    #[tokio::test]
    async fn a_remote_endpoint_with_no_key_is_refused_before_anything_is_written() {
        let (store, dir) = store().await;
        let refused = update(
            store.pool(),
            dir.path(),
            &body("default", "https://example.test/v1", ""),
        )
        .await;
        assert!(refused.is_err());
        assert!(
            aerie_store::providers::list(store.pool(), None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_provider_can_be_disabled_and_enabled_again_without_losing_its_row() {
        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://example.test/v1",
                "models": ["model-a"],
                "api_key": "sk-secret",
                "enabled": false,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert!(!provider.enabled);
        update(
            store.pool(),
            dir.path(),
            &serde_json::to_vec(&serde_json::json!({
                "name": "default",
                "base_url": "https://example.test/v1",
                "models": ["model-a"],
                "enabled": true,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "default")
            .await
            .unwrap();
        assert!(provider.enabled);
    }
    #[tokio::test]
    async fn a_key_is_tested_with_a_completion_when_the_endpoint_has_no_model_list() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buffer = [0u8; 2048];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buffer[..read]);
                let (status, body) = if head.starts_with("GET ") {
                    (404, "not here".to_owned())
                } else {
                    (200, "{}".to_owned())
                };
                let answer = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
                let _ = socket.flush().await;
            }
        });

        let (store, dir) = store().await;
        update(
            store.pool(),
            dir.path(),
            &body("local", &format!("http://{address}/v1"), "sk-local"),
        )
        .await
        .unwrap();
        let added = keys(
            store.pool(),
            dir.path(),
            "POST",
            "/providers/keys",
            &serde_json::to_vec(&serde_json::json!({
                "action": "add",
                "provider": "local",
                "label": "one",
                "credential": "sk-local",
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let id = added.body["keys"][0]["id"].as_str().unwrap().to_owned();
        let answer = keys(
            store.pool(),
            dir.path(),
            "POST",
            "/providers/keys",
            &serde_json::to_vec(&serde_json::json!({
                "action": "test",
                "provider": "local",
                "id": id,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let test = &answer.body["test"];
        assert_eq!(test["ok"], serde_json::json!(true), "{}", test["message"]);
        assert!(
            test["message"]
                .as_str()
                .unwrap()
                .contains("one-token completion"),
            "{}",
            test["message"]
        );
        let key = aerie_store::provider_keys::get(store.pool(), &id)
            .await
            .unwrap();
        assert!(
            key.quarantined_until.is_none(),
            "a 404 list route is not a bad key"
        );
        server.abort();
        store.close().await;
    }
}

/// What a discovery request names: the provider whose key may be used, and what is in the fields.
#[derive(serde::Deserialize)]
struct ModelsRequest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    api_key: String,
}

/// Asks an endpoint which models it serves, with the key that is stored when none was typed.
///
/// The rules are the chat path's: the base URL is normalised to the part a client appends to, the
/// key is the one typed when there is one and otherwise the provider's **sealed** credential opened
/// with the master key, and a refusal names the status and the path rather than only the fact.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not a request, when there is no base URL, or
/// when the endpoint refuses; [`AerieError::Storage`] when the answer is not a model list.
pub async fn models(pool: &AnyPool, data_dir: &std::path::Path, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<ModelsRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a discovery: it needs a base URL".to_owned(),
        ));
    };
    let base_url = aerie_store::providers::clean_base_url(&request.base_url);
    if base_url.is_empty() {
        return Err(AerieError::Invalid(
            "a base URL is needed to find its models".to_owned(),
        ));
    }
    // Validate the transport before opening any stored credential: a same-host scheme downgrade to
    // plaintext http must not open the sealed key or send it in clear (ADR 0070).
    crate::provider::models_target(&base_url)?;
    // A discovery names a saved provider when it can, so the stored key and the row the metadata
    // belongs to come from the same record. The Settings page lists providers the acting account
    // owns as well as the installation's, and Fetch models must open the key for either.
    let provider = if !request.name.trim().is_empty() {
        settings_provider(pool, request.name.trim()).await.ok()
    } else {
        aerie_store::providers::by_base_url(pool, &base_url)
            .await
            .ok()
            .flatten()
    };
    let typed = request.api_key.trim();
    let sealed = match &provider {
        Some(provider) => aerie_store::providers::sealed_credential_of(pool, &provider.id)
            .await
            .ok()
            .flatten()
            .unwrap_or_default(),
        None => String::new(),
    };
    let host_moved = provider.as_ref().is_some_and(|provider| {
        !same_host(&provider.base_url, &base_url)
            || scheme_downgraded(&provider.base_url, &base_url)
    });
    if host_moved && typed.is_empty() && !sealed.is_empty() {
        return Err(AerieError::Invalid(
            "moving a provider to a different host needs its API key again; the stored key is not \
             sent to a new host"
                .to_owned(),
        ));
    }
    let api_key = if !typed.is_empty() {
        typed.to_owned()
    } else if sealed.is_empty() {
        // The stored credential, which is what makes this button work on a provider somebody has
        // already saved. An empty one is a real case: a local endpoint serves without a key.
        String::new()
    } else {
        crate::secrets::sealer_for(pool, data_dir)
            .await?
            .open(&sealed)?
            .expose()
            .to_owned()
    };
    let discovery = crate::provider::discover_catalog_at(&base_url, &api_key).await?;
    // A discovery writes a row only when the endpoint sent metadata. An endpoint that sends none
    // writes nothing, so the shipped catalog or a person's row still decides the level.
    let models: Vec<String> = discovery
        .models
        .iter()
        .map(|model| model.id.clone())
        .collect();
    let details: Vec<serde_json::Value> = discovery
        .models
        .iter()
        .map(|model| {
            serde_json::json!({
                "id": model.id,
                "input_micros_per_million": model.price.as_ref().map(|price| price.input_micros_per_million),
                "output_micros_per_million": model.price.as_ref().map(|price| price.output_micros_per_million),
                "discount_percent": model.price.as_ref().map_or(0, |price| price.discount_percent),
                "free": model.price.as_ref().is_some_and(|price| price.free),
                "capabilities": model.capabilities.clone(),
            })
        })
        .collect();
    if let Some(provider) = provider {
        store_discovery(pool, &provider, &discovery).await;
        // Fetch models is the explicit refresh of the provider's chat list: persist the chat-capable
        // ids beside the prices and capabilities so the next message and the next Settings open see
        // the same list this answer showed.
        if !models.is_empty()
            && let Err(error) =
                aerie_store::providers::set_models(pool, &provider.id, &models).await
        {
            tracing::warn!(%error, provider = %provider.name, "cannot store discovered models");
        }
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({ "models": models, "details": details }),
    })
}

/// Stores the metadata one discovery returned for a saved provider.
///
/// Reasoning records are written only when the endpoint sent a ladder; prices only when it sent a
/// price; capabilities only when the model has no existing traits row, so an operator's claim is
/// not replaced by a discovery. A write that fails is logged rather than returned: the discovery
/// has already answered, and the person is looking at the model list.
async fn store_discovery(
    pool: &AnyPool,
    provider: &aerie_store::providers::Provider,
    discovery: &crate::provider::Discovery,
) {
    for model in &discovery.models {
        if let Some(reasoning) = &model.reasoning {
            let new = aerie_store::provider_model_reasoning::NewRecord {
                provider_id: provider.id.clone(),
                model: model.id.clone(),
                levels: reasoning.levels.clone(),
                default_level: reasoning.default_level,
                mandatory: reasoning.mandatory,
                tool_levels: reasoning.tool_levels.clone(),
                source: aerie_store::provider_model_reasoning::Source::Discovered,
            };
            if let Err(error) = aerie_store::provider_model_reasoning::put(pool, &new).await {
                tracing::warn!(%error, model = %model.id, "cannot store a discovered reasoning record");
            }
        }
        if let Some(price) = &model.price
            && let Err(error) =
                aerie_store::prices::set(pool, &provider.id, &model.id, price.clone()).await
        {
            tracing::warn!(%error, model = %model.id, "cannot store a discovered price");
        }
        if model.capabilities.is_empty() {
            continue;
        }
        match aerie_store::model_fit::traits_of(pool, &provider.id, &model.id).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                let traits = aerie_store::model_fit::Traits {
                    capabilities: model.capabilities.clone(),
                    quality: 0,
                    latency: aerie_store::model_fit::Latency::Standard,
                };
                if let Err(error) =
                    aerie_store::model_fit::set_traits(pool, &provider.id, &model.id, &traits).await
                {
                    tracing::warn!(%error, model = %model.id, "cannot store discovered capabilities");
                }
            }
            Err(error) => {
                tracing::warn!(%error, model = %model.id, "cannot read model traits");
            }
        }
    }
}

/// Refreshes one saved provider from its own model list.
///
/// The endpoint's chat-capable metadata is stored as prices, reasoning, and capabilities. Models
/// the endpoint marks as not chat-capable are removed from the provider's list, as long as at least
/// one model remains. This is what repairs a row written before discovery filtered task models.
///
/// # Errors
///
/// Returns the provider's own discovery errors, and [`AerieError::Storage`] when the stored credential
/// or models row cannot be updated.
pub async fn refresh_provider(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    provider: &aerie_store::providers::Provider,
) -> Result<()> {
    let api_key = match aerie_store::providers::sealed_credential_of(pool, &provider.id).await? {
        Some(sealed) => crate::secrets::sealer_for(pool, data_dir)
            .await?
            .open(&sealed)?
            .expose()
            .to_owned(),
        None => String::new(),
    };
    let discovery = crate::provider::discover_catalog_at(&provider.base_url, &api_key).await?;
    store_discovery(pool, provider, &discovery).await;
    if !discovery.excluded.is_empty() {
        let kept: Vec<String> = provider
            .models
            .iter()
            .filter(|model| !discovery.excluded.contains(model))
            .cloned()
            .collect();
        if !kept.is_empty() && kept.len() != provider.models.len() {
            aerie_store::providers::set_models(pool, &provider.id, &kept).await?;
        }
    }
    Ok(())
}

/// Refreshes every enabled remote provider's discovered metadata, logging failures.
///
/// Loopback endpoints are skipped: they do not publish prices that matter, and a local call is
/// already free in routing. A failure on one provider is logged and does not stop the others.
pub async fn refresh_remote(pool: &AnyPool, data_dir: &std::path::Path) {
    let providers = match aerie_store::providers::all(pool).await {
        Ok(providers) => providers,
        Err(error) => {
            tracing::warn!(%error, "cannot list providers to refresh model metadata");
            return;
        }
    };
    for provider in providers {
        if !provider.enabled || aerie_store::routing::is_loopback(&provider.base_url) {
            continue;
        }
        if let Err(error) = refresh_provider(pool, data_dir, &provider).await {
            tracing::warn!(
                %error,
                provider = %provider.name,
                "cannot refresh a provider's model metadata"
            );
        }
    }
}
