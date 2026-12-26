//! The provider call path.
//!
//! A worker never calls a provider directly. It takes an admission slot from
//! the broker for the instance, and the broker paces the call. A full queue
//! returns [`aerie_core::AerieError::Busy`], so the caller can choose another
//! instance or another model.
//!
//! Each call appends one `provider.call` audit row. The row holds the model,
//! the duration, and the outcome. It never holds the key, the prompt, or the
//! reply.

// The listener and the command line are both callers now, and a call that spends
// another account's credential goes through the grant gate first. The module still
// allows dead code because several helpers are reached only by one of the two.
#![allow(dead_code)]

use std::sync::OnceLock;
use std::time::Instant;

use aerie_core::Result;
use aerie_llm::{Config, Message};
use serde_json::json;
use sqlx::AnyPool;

use crate::broker::{Broker, InstanceKey, Pace};

/// The pool that receives the audit rows for provider calls.
///
/// [`Context`] has no pool field, and adding one needs a change to the command
/// line constructors that this change does not make, so the hub listener
/// installs the pool once at startup.
static AUDIT_POOL: OnceLock<AnyPool> = OnceLock::new();

/// Installs the pool that provider calls write their audit rows to.
///
/// The hub listener calls this once at startup. A second call keeps the first
/// pool, because the audit chain needs one writer per process.
pub fn set_audit_pool(pool: AnyPool) {
    let _ = AUDIT_POOL.set(pool);
}

/// The state that one provider call needs.
#[derive(Debug)]
pub struct Context<'a> {
    /// The broker for every instance.
    pub broker: &'a Broker,
    /// The instance to use.
    pub key: InstanceKey,
    /// The pacing rules for the instance.
    pub pace: Pace,
    /// The endpoint and the key.
    pub config: Config,
    /// The grant gate, when the credential this call spends belongs to somebody
    /// else. `None` means the hub is spending its own provider, which needs no
    /// grant: a grant governs another member's key and not the installation's.
    pub gate: Option<&'a Gate<'a>>,
}

/// What a call must be permitted by, and what it is charged to.
///
/// The gate exists because a grant is only real if the path that spends the
/// credential asks. It holds the two facts a permission needs — who is calling and
/// which provider's key would be spent — and the purpose, which is the part of a
/// grant that a model name alone cannot express.
#[derive(Debug)]
pub struct Gate<'a> {
    /// The store that holds the grants.
    pub pool: &'a AnyPool,
    /// The account the call is for.
    pub user_id: &'a str,
    /// The provider whose credential would be spent, by name.
    pub provider_name: &'a str,
    /// What the call is for.
    pub purpose: aerie_store::grants::Purpose,
    /// The current UTC day, which the caller supplies because the store does no
    /// calendar arithmetic.
    pub day: &'a str,
}

/// Calls one provider instance through the broker.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Busy`] when the broker queue is full or
/// the instance is quarantined. Returns the client error when the provider
/// call fails.
pub async fn call(context: &Context<'_>, messages: &[Message]) -> Result<String> {
    Ok(call_with_usage(context, messages).await?.0)
}

/// Calls the provider and returns the reply with its token usage.
///
/// The usage is the provider's, and a provider that reports none gives zeros.
/// The audit row holds the counts as well as the duration, so a turn's cost can
/// be added up without reading a reply.
///
/// # Errors
///
/// Returns the same errors as [`call`].
/// Asks the gate whether this call may happen, and returns the grant it will be
/// charged to.
///
/// `None` means there is no gate, which is the hub spending its own key. `Ok(None)`
/// from a present gate would be wrong, so the two cases are kept apart by the
/// caller: a gate that cannot find a permission is an error, and a gate whose
/// provider the caller owns returns a grant with no identifier.
async fn admit(context: &Context<'_>) -> Result<Option<aerie_store::grants::Grant>> {
    let Some(gate) = context.gate else {
        return Ok(None);
    };
    let permit = aerie_store::grants::permits(
        gate.pool,
        gate.user_id,
        gate.provider_name,
        &context.config.model,
        gate.purpose,
        gate.day,
    )
    .await?;
    Ok(Some(permit))
}

/// Calls the configured provider and returns the answer with the tokens it cost.
///
/// This is `call` for the callers that record usage, which is every path the model runs on: the
/// planner loop, the surfaces, and the OpenAI-compatible server.
pub async fn call_with_usage(
    context: &Context<'_>,
    messages: &[Message],
) -> Result<(String, aerie_llm::TokenUsage)> {
    // The grant is checked before the call, so a caller without one learns it
    // without spending anything at the provider. The token count is not known yet,
    // so the cap cannot be fully applied here; that is what the charge after the
    // reply is for.
    let permit = admit(context).await?;
    let started = Instant::now();
    let result = async {
        let _permit = context.broker.admit(&context.key, context.pace).await?;
        aerie_llm::client::complete_with_usage(&context.config, messages).await
    }
    .await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    // The cost is computed before the audit row so that one row carries both facts:
    // what the call used and what it will be charged. `None` means the model has no
    // price, which is a different statement from a price of zero.
    let cost = match (&result, context.gate, &permit) {
        (Ok((_, usage)), Some(gate), Some(permit)) => {
            cost_of(
                gate.pool,
                &permit.provider_id,
                &context.config.model,
                *usage,
            )
            .await
        }
        _ => None,
    };
    audit(
        &context.config.model,
        duration_ms,
        result.is_ok(),
        result.as_ref().ok().map(|(_, usage)| *usage),
        cost,
    )
    .await;
    let (reply, usage) = result?;
    // The charge is the second half of the cap. A cap that is only checked before a
    // call is advisory, because the tokens that pass it are the ones this call just
    // spent; refusing here withholds the reply so the caller cannot proceed on a
    // grant that is spent.
    if let (Some(gate), Some(permit)) = (context.gate, &permit)
        && !permit.id.is_empty()
    {
        let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
        let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
        let tokens = input.saturating_add(output);
        let micros = cost.map_or(0, |(micros, _)| micros);
        // The ledger names the caller, the provider, and the model: the question it answers is
        // "who spent another person's tokens this month, and on what", which the running total
        // cannot answer once the call is over.
        aerie_store::grants::charge(
            gate.pool,
            &permit.id,
            &aerie_store::grants::Call {
                caller: gate.user_id.to_owned(),
                provider_id: permit.provider_id.clone(),
                provider: gate.provider_name.to_owned(),
                model: context.config.model.clone(),
                day: gate.day.to_owned(),
                called_at: aerie_core::now_unix(),
                tokens,
                cost_micros: micros,
            },
        )
        .await?;
    }
    Ok((reply, usage))
}

/// Returns the cost of one call and whether a price was found.
///
/// The provider is named by its identifier, which comes from the grant that
/// permitted the call. Resolving it by name would fail for exactly the caller a grant
/// exists for: the grantee does not own the provider and cannot see it anywhere else.
async fn cost_of(
    pool: &AnyPool,
    provider_id: &str,
    model: &str,
    usage: aerie_llm::TokenUsage,
) -> Option<(i64, bool)> {
    let input = i64::try_from(usage.input_tokens).unwrap_or(i64::MAX);
    let output = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
    let micros = aerie_store::prices::cost_micros(pool, provider_id, model, input, output)
        .await
        .ok()?;
    Some((micros.unwrap_or_default(), micros.is_some()))
}

/// Returns one embedding vector per input through one provider instance.
///
/// The call takes the same broker slot as [`call`], so the instance paces it
/// and one audit row records it.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Busy`] when the broker queue is full or
/// the instance is quarantined. Returns the client error when the provider
/// call fails.
pub async fn embed(context: &Context<'_>, input: &[String]) -> Result<Vec<Vec<f32>>> {
    // An embedding spends the same credential a completion does, so it asks the
    // same question. It is not charged, because the provider reports no token
    // usage for one; a provider that does not report usage cannot be capped and the
    // row says so.
    let _permit = admit(context).await?;
    let started = Instant::now();
    let result = async {
        let _permit = context.broker.admit(&context.key, context.pace).await?;
        aerie_llm::embed(&context.config, input).await
    }
    .await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    audit(
        &context.config.model,
        duration_ms,
        result.is_ok(),
        None,
        None,
    )
    .await;
    result
}

/// Appends one `provider.call` audit row.
///
/// A call with no installed pool writes no row. A failed row write is a
/// warning, so a provider reply is not lost because the audit log is busy.
async fn audit(
    model: &str,
    duration_ms: u64,
    ok: bool,
    usage: Option<aerie_llm::TokenUsage>,
    cost: Option<(i64, bool)>,
) {
    let Some(pool) = AUDIT_POOL.get() else {
        return;
    };
    let usage = usage.unwrap_or_default();
    // `priced` is present because "no price" and "a price of zero" are different
    // facts and the row is the only place the difference survives.
    let detail = json!({
        "model": model,
        "duration_ms": duration_ms,
        "ok": ok,
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cost_micros": cost.map_or(0, |(micros, _)| micros),
        "priced": cost.is_some_and(|(_, priced)| priced),
    });
    if let Err(error) = aerie_store::append_audit(pool, None, None, "provider.call", &detail).await
    {
        tracing::warn!(%error, "cannot write the provider audit row");
    }
}

/// Splits a base URL into whether it is TLS and its authority-and-path remainder.
fn split_models_scheme(base: &str) -> Result<(bool, &str)> {
    if let Some(rest) = base.strip_prefix("https://") {
        return Ok((true, rest));
    }
    if let Some(rest) = base.strip_prefix("http://") {
        return Ok((false, rest));
    }
    Err(aerie_core::AerieError::Invalid(
        "the base URL starts with https:// or http://".to_owned(),
    ))
}

/// Splits the remainder after a scheme into its authority and its path.
fn split_authority_path(rest: &str) -> (&str, &str) {
    match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    }
}

/// True when a port tail is a non-empty run of ASCII digits.
fn valid_port_digits(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
}

/// Validates the IPv6 bracket and optional port tail that follows it.
fn validate_ipv6_tail(after_bracket: &str) -> Result<()> {
    let Some((_, remainder)) = after_bracket.split_once(']') else {
        return Err(aerie_core::AerieError::Invalid(
            "the base URL has an unclosed IPv6 host".to_owned(),
        ));
    };
    if remainder.is_empty() {
        return Ok(());
    }
    let Some(port) = remainder.strip_prefix(':') else {
        return Err(aerie_core::AerieError::Invalid(
            "the base URL authority has characters after the IPv6 host".to_owned(),
        ));
    };
    if !valid_port_digits(port) {
        return Err(aerie_core::AerieError::Invalid(
            "the base URL port is not a number".to_owned(),
        ));
    }
    Ok(())
}

/// Validates the authority's characters and any bracket or port tail.
fn validate_authority(authority: &str) -> Result<()> {
    if authority.contains('@')
        || authority.contains('\\')
        || authority
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(aerie_core::AerieError::Invalid(
            "the base URL authority holds a character it cannot carry".to_owned(),
        ));
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        return validate_ipv6_tail(after_bracket);
    }
    if let Some((_, port)) = authority.split_once(':')
        && !valid_port_digits(port)
    {
        return Err(aerie_core::AerieError::Invalid(
            "the base URL port is not a number".to_owned(),
        ));
    }
    Ok(())
}

/// Adds the scheme's default port when the authority names none.
fn authority_with_port(authority: &str, port: u16) -> String {
    if authority.starts_with('[') {
        if authority.ends_with(']') {
            return format!("{authority}:{port}");
        }
        return authority.to_owned();
    }
    if authority.contains(':') {
        return authority.to_owned();
    }
    format!("{authority}:{port}")
}

/// Parses the target and refuses plaintext `http` to a non-loopback host.
fn parse_models_target(authority: &str, tls: bool) -> Result<crate::http::Target> {
    let mut target = crate::http::Target::parse(authority)?;
    target.tls = tls;
    let host = target.host.trim_start_matches('[').trim_end_matches(']');
    if !tls && !crate::http::is_loopback_host(host) {
        return Err(aerie_core::AerieError::Invalid(
            "a plaintext http base URL is allowed only to a loopback provider".to_owned(),
        ));
    }
    Ok(target)
}

/// Turns a base URL into the target and path that ask it for its models.
///
/// Pure, so the shape is tested without a network. A base URL names a scheme and often no port; a
/// `Target` names a port and no scheme, so the scheme's default is used and the two agree.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] for an address that is not `https://` or `http://`.
pub fn models_target(base_url: &str) -> Result<(crate::http::Target, String)> {
    let base = base_url.trim().trim_end_matches('/');
    let (tls, rest) = split_models_scheme(base)?;
    let (authority, path) = split_authority_path(rest);
    validate_authority(authority)?;
    let port = if tls { 443 } else { 80 };
    let authority = authority_with_port(authority, port);
    let target = parse_models_target(&authority, tls)?;
    Ok((target, format!("{}/models", path.trim_end_matches('/'))))
}

/// One model an endpoint lists, with the metadata it chose to send.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredModel {
    /// The model identifier.
    pub id: String,
    /// The reasoning ladder the endpoint described, or `None` when it described nothing.
    pub reasoning: Option<DiscoveredReasoning>,
    /// The price the endpoint published, or `None` when it published none.
    pub price: Option<aerie_store::prices::Price>,
    /// The capability words the endpoint marked true, sorted by name.
    pub capabilities: Vec<String>,
}

/// What one endpoint's model list says.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Discovery {
    /// The chat-capable models, with the metadata each row carried.
    pub models: Vec<DiscoveredModel>,
    /// The model identifiers the endpoint marked as not chat-capable.
    pub excluded: Vec<String>,
}

/// The reasoning ladder an endpoint describes for one model.
///
/// The shape is OpenRouter's: `supported_efforts` (or `levels`), `default_effort`, and `mandatory`
/// (or `optional: false`). A tool-only list is read from `tool_levels` or `tool_efforts` when an
/// endpoint sends one. Unknown words are dropped rather than stored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredReasoning {
    /// The supported levels, cheapest first.
    pub levels: Vec<aerie_store::provider_model_reasoning::Level>,
    /// The level a request that names none uses.
    pub default_level: aerie_store::provider_model_reasoning::Level,
    /// True when the model always reasons.
    pub mandatory: bool,
    /// The levels a call that offers function tools may use.
    pub tool_levels: Option<Vec<aerie_store::provider_model_reasoning::Level>>,
}

/// Reads one model's `reasoning` object, or `None` when the row has none.
fn discovered_reasoning(row: &serde_json::Value) -> Option<DiscoveredReasoning> {
    use aerie_store::provider_model_reasoning::Level;
    let object = row.get("reasoning")?.as_object()?;
    let words = object
        .get("supported_efforts")
        .or_else(|| object.get("levels"))?
        .as_array()?;
    let mut levels: Vec<Level> = words
        .iter()
        .filter_map(serde_json::Value::as_str)
        .filter_map(Level::parse)
        .collect();
    levels.sort_unstable();
    levels.dedup();
    if levels.is_empty() {
        return None;
    }
    let default_level = object
        .get("default_effort")
        .and_then(serde_json::Value::as_str)
        .and_then(Level::parse)
        .filter(|level| levels.contains(level))
        .unwrap_or(levels[0]);
    let mandatory = object
        .get("mandatory")
        .and_then(serde_json::Value::as_bool)
        .or_else(|| {
            object
                .get("optional")
                .and_then(serde_json::Value::as_bool)
                .map(|optional| !optional)
        })
        .unwrap_or(false);
    let tool_levels = object
        .get("tool_levels")
        .or_else(|| object.get("tool_efforts"))
        .and_then(serde_json::Value::as_array)
        .map(|words| {
            let allowed = levels.clone();
            let mut tool: Vec<Level> = words
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(Level::parse)
                .filter(|level| allowed.contains(level))
                .collect();
            tool.sort_unstable();
            tool.dedup();
            tool
        })
        .filter(|levels| !levels.is_empty());
    Some(DiscoveredReasoning {
        levels,
        default_level,
        mandatory,
        tool_levels,
    })
}

/// Reads whether one model row is a chat model rather than another task model.
///
/// A row without metadata is kept: an OpenAI-compatible endpoint that sends only an identifier is
/// the ordinary case, and it must stay routable. A row that describes itself as another task — a
/// decision model, for example — or that cannot produce text is dropped instead.
fn discovered_chat_capable(row: &serde_json::Value) -> bool {
    if let Some(task) = row
        .pointer("/metadata/capabilities/task")
        .and_then(serde_json::Value::as_str)
    {
        let task = task.trim();
        if !task.is_empty()
            && !task.eq_ignore_ascii_case("chat")
            && !task.eq_ignore_ascii_case("text-generation")
        {
            return false;
        }
    }
    if let Some(modalities) = row
        .pointer("/architecture/output_modalities")
        .and_then(serde_json::Value::as_array)
    {
        let names: Vec<&str> = modalities
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if !names.is_empty() && !names.iter().any(|name| name.eq_ignore_ascii_case("text")) {
            return false;
        }
    }
    row.pointer("/metadata/limits/max_output_tokens")
        .and_then(serde_json::Value::as_f64)
        != Some(0.0)
}

/// Converts a published price in dollars per million tokens into millionths of a dollar.
fn usd_per_million_to_micros(value: f64) -> Option<i64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let micros = (value * 1_000_000.0).round();
    if !micros.is_finite() || micros < 0.0 || micros > i64::MAX as f64 {
        return None;
    }
    // `as` truncates, and the value was rounded above; the range check makes it exact.
    #[allow(clippy::cast_possible_truncation)]
    Some(micros as i64)
}

/// Reads one model row's published price, when the row carries one in dollars.
fn discovered_price(row: &serde_json::Value) -> Option<aerie_store::prices::Price> {
    use aerie_store::prices::{Confidence, Price};
    let pricing = row.pointer("/metadata/pricing")?.as_object()?;
    if pricing
        .get("currency")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|currency| !currency.eq_ignore_ascii_case("USD"))
    {
        return None;
    }
    if pricing
        .get("pricing_tbd")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let input = usd_per_million_to_micros(pricing.get("input_per_million")?.as_f64()?)?;
    let output = usd_per_million_to_micros(pricing.get("output_per_million")?.as_f64()?)?;
    Some(Price {
        input_micros_per_million: input,
        output_micros_per_million: output,
        discount_percent: 0,
        free: input == 0 && output == 0,
        discount_until: None,
        source: Some("the provider's model list".to_owned()),
        confidence: Confidence::Reported,
    })
}

/// Reads the capability names one model row marks true.
fn discovered_capabilities(row: &serde_json::Value) -> Vec<String> {
    let Some(capabilities) = row
        .pointer("/metadata/capabilities")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    let mut words: Vec<String> = capabilities
        .iter()
        .filter(|(_, value)| value.as_bool() == Some(true))
        .map(|(name, _)| name.clone())
        .collect();
    words.sort();
    words
}

/// Asks an endpoint which models it serves, with metadata and the non-chat ids it excluded.
///
/// This is the same route an OpenAI client uses, so a key that cannot list models here is a key that
/// will not answer a chat request either. An empty key sends no `Authorization` header at all: a
/// local endpoint serves without one, and `Bearer ` with nothing after it is not a credential.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the endpoint refuses, naming the status and the
/// path, and [`aerie_core::AerieError::Storage`] when the answer is not a model list or contains no
/// chat-capable model.
pub async fn discover_catalog_at(base_url: &str, api_key: &str) -> Result<Discovery> {
    let (target, models_path) = models_target(base_url)?;
    let key = api_key.trim();
    let authorization = format!("Bearer {key}");
    let headers: Vec<(&str, &str)> = if key.is_empty() {
        Vec::new()
    } else {
        vec![("authorization", authorization.as_str())]
    };
    let request = crate::http::get_request(&target, &models_path, &headers)?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        let hint = match answer.status {
            401 | 403 => ". The provider refused the key; check it, or save the right one",
            404 => ". A provider's base URL usually ends in /v1",
            _ => "",
        };
        return Err(aerie_core::AerieError::Invalid(format!(
            "{} answered {} for {models_path}{hint}",
            target.host, answer.status
        )));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| aerie_core::AerieError::Storage(format!("the model list: {e}")))?;
    let rows = parsed["data"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return Err(aerie_core::AerieError::Storage(
            "the endpoint answered with no models".to_owned(),
        ));
    }
    let mut discovery = Discovery::default();
    for row in &rows {
        let Some(id) = row["id"].as_str().map(str::to_owned) else {
            continue;
        };
        if !discovered_chat_capable(row) {
            discovery.excluded.push(id);
            continue;
        }
        discovery.models.push(DiscoveredModel {
            id,
            reasoning: discovered_reasoning(row),
            price: discovered_price(row),
            capabilities: discovered_capabilities(row),
        });
    }
    if discovery.models.is_empty() {
        return Err(aerie_core::AerieError::Storage(
            "the endpoint answered with no chat-capable models".to_owned(),
        ));
    }
    Ok(discovery)
}

/// Asks an endpoint which chat models it serves, with the metadata each row carries.
///
/// Decision and other non-chat task models are left out, so a provider list cannot route a chat
/// request to a model that refuses it.
///
/// # Errors
///
/// Returns the same errors as [`discover_catalog_at`].
pub async fn discover_at(base_url: &str, api_key: &str) -> Result<Vec<DiscoveredModel>> {
    Ok(discover_catalog_at(base_url, api_key).await?.models)
}

/// Asks an endpoint which models it serves.
///
/// This is the same route an OpenAI client uses, so a key that cannot list models here is a key that
/// will not answer a chat request either. An empty key sends no `Authorization` header at all: a
/// local endpoint serves without one, and `Bearer ` with nothing after it is not a credential.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the endpoint refuses, naming the status and the
/// path, and [`aerie_core::AerieError::Storage`] when the answer is not a model list.
pub async fn models_at(base_url: &str, api_key: &str) -> Result<Vec<String>> {
    Ok(discover_at(base_url, api_key)
        .await?
        .into_iter()
        .map(|model| model.id)
        .collect())
}

/// Asks an endpoint for a one-token completion, to check a credential that cannot list models.
///
/// Some OpenAI-compatible servers serve chat but not `/models` (a proxy with a fixed model, a small
/// local build). A key that answers here is usable; the test spends one token rather than declaring
/// a working key broken. It is only called when [`models_at`] said the list route is absent.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Invalid`] when the endpoint refuses, naming the status.
pub async fn probe_at(base_url: &str, api_key: &str, model: &str) -> Result<()> {
    let (target, models_path) = models_target(base_url)?;
    let path = models_path
        .strip_suffix("/models")
        .map(|base| format!("{base}/chat/completions"))
        .unwrap_or_else(|| "/chat/completions".to_owned());
    let key = api_key.trim();
    let authorization = format!("Bearer {key}");
    let headers: Vec<(&str, &str)> = if key.is_empty() {
        Vec::new()
    } else {
        vec![("authorization", authorization.as_str())]
    };
    let body = serde_json::json!({
        "model": model,
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "ping"}],
    })
    .to_string();
    let request = crate::http::post_request(
        &target,
        &path,
        &headers,
        "application/json",
        body.as_bytes(),
    )?;
    let answer = crate::http::exchange(&target, &crate::http::Limits::default(), &request).await?;
    if answer.status != 200 {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{} answered {} for {path}",
            target.host, answer.status
        )));
    }
    Ok(())
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn a_base_url_becomes_a_target_and_a_models_path() {
        // A URL names a scheme and often no port; the `Target` names a port and no scheme, so the
        // scheme's default is what the two agree on.
        let (target, path) = models_target("https://api.example.com/v1").unwrap();
        assert_eq!(path, "/v1/models");
        assert!(target.tls);
        assert_eq!(target.port, 443);
        assert_eq!(target.host, "api.example.com");

        let (target, path) = models_target("http://127.0.0.1:11434/v1/").unwrap();
        assert_eq!(path, "/v1/models");
        assert!(!target.tls);
        assert_eq!(target.port, 11434);

        // No path at all is the root, which some endpoints serve.
        let (_, path) = models_target("https://api.example.com").unwrap();
        assert_eq!(path, "/models");

        assert!(
            models_target("api.example.com/v1").is_err(),
            "a scheme is required"
        );

        // Plaintext http is permitted only to a loopback host, and the authority rejects userinfo,
        // backslashes, whitespace and a lookalike host.
        assert!(models_target("http://api.example.com/v1").is_err());
        assert!(models_target("http://127.0.0.1.evil.test/v1").is_err());
        assert!(models_target("http://user@127.0.0.1:11434/v1").is_err());
        assert!(models_target("http://127.0.0.1\\@evil.test/v1").is_err());
        assert!(models_target("http://127.0.0.1:11434 /v1").is_err());
        assert!(models_target("http://[::1].evil.test/v1").is_err());
        assert!(models_target("http://[::1]x/v1").is_err());
        let (target, path) = models_target("http://[::1]:11434/v1").unwrap();
        assert_eq!(target.host, "[::1]");
        assert_eq!(target.port, 11434);
        assert!(!target.tls);
        assert_eq!(path, "/v1/models");
    }

    #[test]
    fn discovery_reads_the_openrouter_reasoning_object_and_nothing_when_it_is_absent() {
        use aerie_store::provider_model_reasoning::Level;
        let row = serde_json::json!({
            "id": "openai/gpt-5.2",
            "reasoning": {
                "supported_efforts": ["high", "low", "medium"],
                "default_effort": "medium",
                "mandatory": true
            }
        });
        let reasoning = discovered_reasoning(&row).expect("the object was not read");
        assert_eq!(
            reasoning.levels,
            vec![Level::Low, Level::Medium, Level::High],
            "the levels were not ordered cheapest first"
        );
        assert_eq!(reasoning.default_level, Level::Medium);
        assert!(reasoning.mandatory);

        // `levels` and `optional: false` are the other spelling the design names.
        let row = serde_json::json!({
            "id": "vendor/model",
            "reasoning": {
                "levels": ["none", "low", "high"],
                "default_effort": "low",
                "optional": false,
                "tool_levels": ["none"]
            }
        });
        let reasoning = discovered_reasoning(&row).expect("the alternate spelling was not read");
        assert_eq!(reasoning.levels, vec![Level::None, Level::Low, Level::High]);
        assert_eq!(reasoning.default_level, Level::Low);
        assert!(reasoning.mandatory, "optional: false means mandatory");
        assert_eq!(reasoning.tool_levels, Some(vec![Level::None]));

        // A model with no reasoning object writes nothing.
        assert_eq!(
            discovered_reasoning(&serde_json::json!({"id": "plain-model"})),
            None,
            "an endpoint without metadata invented a ladder"
        );
        // An object with no known level writes nothing either.
        assert_eq!(
            discovered_reasoning(&serde_json::json!({
                "id": "odd",
                "reasoning": {"supported_efforts": ["ultra"]}
            })),
            None,
            "an unknown level was stored"
        );
        // A default outside the ladder falls back to the lowest supported level.
        let reasoning = discovered_reasoning(&serde_json::json!({
            "id": "odd",
            "reasoning": {"supported_efforts": ["low", "high"], "default_effort": "max"}
        }))
        .expect("the ladder was not read");
        assert_eq!(reasoning.default_level, Level::Low);
    }

    #[test]
    fn decision_models_are_not_chat_models_and_plain_rows_are_kept() {
        let decision = serde_json::json!({
            "id": "bison-1",
            "metadata": {
                "capabilities": {"streaming": false, "task": "decision"},
                "limits": {"max_output_tokens": 0}
            },
            "architecture": {"output_modalities": ["decisions"]}
        });
        assert!(!discovered_chat_capable(&decision));

        // Any task other than chat is not a chat model, even without the other markers.
        let embedding = serde_json::json!({
            "id": "embed-1",
            "metadata": {"capabilities": {"task": "embeddings"}}
        });
        assert!(!discovered_chat_capable(&embedding));

        let no_text = serde_json::json!({
            "id": "image-1",
            "architecture": {"output_modalities": ["image"]}
        });
        assert!(!discovered_chat_capable(&no_text));

        let no_output = serde_json::json!({
            "id": "silent-1",
            "metadata": {"limits": {"max_output_tokens": 0}}
        });
        assert!(!discovered_chat_capable(&no_output));

        let chat = serde_json::json!({
            "id": "qwen-1",
            "metadata": {
                "capabilities": {"streaming": true, "tools": true},
                "limits": {"max_output_tokens": 262144}
            },
            "architecture": {"output_modalities": ["text"]}
        });
        assert!(discovered_chat_capable(&chat));

        // A row with no metadata is the ordinary OpenAI-compatible shape and stays routable.
        assert!(discovered_chat_capable(&serde_json::json!({"id": "plain"})));
    }

    #[test]
    fn a_published_price_is_read_in_micros_and_an_unknown_one_is_skipped() {
        use aerie_store::prices::Confidence;
        let row = serde_json::json!({
            "id": "qwen-1",
            "metadata": {"pricing": {
                "input_per_million": 0.06,
                "output_per_million": 0.36,
                "currency": "USD",
                "pricing_tbd": false
            }}
        });
        let price = discovered_price(&row).expect("the price was not read");
        assert_eq!(price.input_micros_per_million, 60_000);
        assert_eq!(price.output_micros_per_million, 360_000);
        assert_eq!(price.confidence, Confidence::Reported);
        assert_eq!(price.source.as_deref(), Some("the provider's model list"));
        assert!(!price.free);

        let free = serde_json::json!({
            "id": "free-1",
            "metadata": {"pricing": {
                "input_per_million": 0,
                "output_per_million": 0,
                "currency": "USD"
            }}
        });
        let price = discovered_price(&free).expect("the free price was not read");
        assert!(price.free);
        assert_eq!(price.input_micros_per_million, 0);

        // A price that is not yet settled, or is in another currency, is not stored as dollars.
        for pricing in [
            serde_json::json!({
                "input_per_million": 0.1,
                "output_per_million": 0.2,
                "currency": "USD",
                "pricing_tbd": true
            }),
            serde_json::json!({
                "input_per_million": 0.1,
                "output_per_million": 0.2,
                "currency": "EUR"
            }),
            serde_json::json!({
                "input_per_million": -1,
                "output_per_million": 0.2,
                "currency": "USD"
            }),
        ] {
            let row = serde_json::json!({"id": "odd", "metadata": {"pricing": pricing}});
            assert_eq!(discovered_price(&row), None, "a price was invented");
        }

        let capabilities = discovered_capabilities(&serde_json::json!({
            "id": "qwen-1",
            "metadata": {"capabilities": {
                "tools": true,
                "vision": false,
                "streaming": true,
                "task": "chat"
            }}
        }));
        assert_eq!(
            capabilities,
            vec!["streaming".to_owned(), "tools".to_owned()]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    const DAY: &str = "2026-11-03";

    /// A store with one provider owned by `owner`, and one other account.
    async fn fixture() -> (Store, String, String) {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner_id = owner.user_id.to_string();
        let other = aerie_store::users::create(
            store.pool(),
            "other",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        aerie_store::providers::add(
            store.pool(),
            Some(&owner_id),
            "mine",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            // A port nothing listens on, so a call that gets past the gate fails
            // with a transport error and not a permission error.
            "http://127.0.0.1:9/v1",
            "sealed",
            &["qwen3-coder".to_owned()],
        )
        .await
        .unwrap();
        (store, owner_id, other.id.to_string())
    }

    fn context<'a>(broker: &'a Broker, gate: Option<&'a Gate<'a>>) -> Context<'a> {
        Context {
            broker,
            key: InstanceKey::new("test", "configured"),
            pace: Pace::default(),
            config: Config {
                base_url: "http://127.0.0.1:9/v1".to_owned(),
                api_key: aerie_llm::SecretKey::new("test".to_owned()),
                model: "qwen3-coder".to_owned(),
                reasoning_effort: None,
                reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
                tools: Vec::new(),
                headers: Vec::new(),
            },
            gate,
        }
    }

    fn messages() -> Vec<Message> {
        vec![Message::User {
            content: "hello".to_owned(),
        }]
    }

    #[tokio::test]
    async fn a_call_without_a_grant_is_refused_before_the_provider_is_reached() {
        let (store, _owner, other) = fixture().await;
        let broker = Broker::new();
        let gate = Gate {
            pool: store.pool(),
            user_id: &other,
            provider_name: "mine",
            purpose: aerie_store::grants::Purpose::General,
            day: DAY,
        };
        let error = call_with_usage(&context(&broker, Some(&gate)), &messages())
            .await
            .expect_err("a call with no grant reached the provider");
        assert_eq!(error.code(), "policy_denied", "{}", error.message());
        assert!(
            error.message().contains("qwen3-coder"),
            "the refusal does not name the model: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_call_with_a_grant_gets_past_the_gate_and_fails_on_the_transport() {
        let (store, owner, other) = fixture().await;
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &other, "active")
            .await
            .unwrap();
        aerie_store::grants::grant(
            store.pool(),
            &aerie_store::grants::NewGrant {
                grantor: &owner,
                provider_name: "mine",
                grantee: aerie_store::grants::Grantee::Team(&team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[],
                caps: aerie_store::grants::Caps {
                    tokens_per_day: Some(1000),
                    tokens_per_month: None,
                    micros_per_month: None,
                },
                expires_at: aerie_core::now_unix() + 3600,
            },
        )
        .await
        .unwrap();
        let broker = Broker::new();
        let gate = Gate {
            pool: store.pool(),
            user_id: &other,
            provider_name: "mine",
            purpose: aerie_store::grants::Purpose::General,
            day: DAY,
        };
        let error = call_with_usage(&context(&broker, Some(&gate)), &messages())
            .await
            .expect_err("the test endpoint answers");
        assert_ne!(
            error.code(),
            "policy_denied",
            "the call was refused by the grant and not by the transport: {}",
            error.message()
        );
        // A call that produced no tokens charges nothing, so the cap is untouched.
        let spent: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(tokens), 0) FROM grant_usage")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(spent, 0, "a failed call was charged tokens");
        store.close().await;
    }

    #[tokio::test]
    async fn an_owner_needs_no_grant_and_is_charged_nothing() {
        let (store, owner, _other) = fixture().await;
        let broker = Broker::new();
        let gate = Gate {
            pool: store.pool(),
            user_id: &owner,
            provider_name: "mine",
            purpose: aerie_store::grants::Purpose::General,
            day: DAY,
        };
        let error = call_with_usage(&context(&broker, Some(&gate)), &messages())
            .await
            .expect_err("the test endpoint answers");
        assert_ne!(
            error.code(),
            "policy_denied",
            "the owner was refused their own provider: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_priced_call_is_charged_what_the_price_says() {
        let (store, owner, other) = fixture().await;
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &other, "active")
            .await
            .unwrap();
        let grant_id = aerie_store::grants::grant(
            store.pool(),
            &aerie_store::grants::NewGrant {
                grantor: &owner,
                provider_name: "mine",
                grantee: aerie_store::grants::Grantee::Team(&team),
                models: &["qwen3-coder".to_owned()],
                purposes: &[],
                caps: aerie_store::grants::Caps {
                    tokens_per_day: None,
                    tokens_per_month: Some(10_000_000),
                    // Exactly the cost of one call, so the second is refused.
                    micros_per_month: Some(3_000_000),
                },
                expires_at: aerie_core::now_unix() + 3600,
            },
        )
        .await
        .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), Some(&owner), "mine")
            .await
            .unwrap();
        aerie_store::prices::set(
            store.pool(),
            &provider.id,
            "qwen3-coder",
            aerie_store::prices::Price::per_million(1_000_000, 2_000_000),
        )
        .await
        .unwrap();
        let usage = aerie_llm::TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
        };
        let cost = cost_of(store.pool(), &provider.id, "qwen3-coder", usage)
            .await
            .expect("a priced model reported no cost");
        assert_eq!(cost, (3_000_000, true));
        aerie_store::grants::charge(
            store.pool(),
            &grant_id,
            &aerie_store::grants::Call {
                caller: "member".to_owned(),
                provider_id: "p-1".to_owned(),
                provider: "acme".to_owned(),
                model: "a-model".to_owned(),
                day: DAY.to_owned(),
                called_at: aerie_core::now_unix(),
                tokens: 2_000_000,
                cost_micros: cost.0,
            },
        )
        .await
        .unwrap();
        let spent: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(cost_micros), 0) FROM grant_usage")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(
            spent, 3_000_000,
            "the cost was not recorded against the grant"
        );
        // And the monthly cost cap now refuses the next call of that size.
        let refused = aerie_store::grants::permits(
            store.pool(),
            &other,
            "mine",
            "qwen3-coder",
            aerie_store::grants::Purpose::General,
            DAY,
        )
        .await;
        assert!(refused.is_err(), "the cost cap was not reached");
        store.close().await;
    }

    #[tokio::test]
    async fn an_unpriced_model_reports_no_cost_rather_than_zero() {
        let (store, owner, _other) = fixture().await;
        let provider = aerie_store::providers::resolve(store.pool(), Some(&owner), "mine")
            .await
            .unwrap();
        let cost = cost_of(
            store.pool(),
            &provider.id,
            "qwen3-coder",
            aerie_llm::TokenUsage {
                input_tokens: 10,
                output_tokens: 10,
            },
        )
        .await
        .expect("the provider is there");
        assert_eq!(cost, (0, false), "an unpriced model claimed a price");
        store.close().await;
    }

    #[tokio::test]
    async fn the_gate_is_absent_for_the_installation_provider() {
        let (store, _owner, _other) = fixture().await;
        let broker = Broker::new();
        // No gate at all is the hub spending its own key, which needs no grant.
        let error = call_with_usage(&context(&broker, None), &messages())
            .await
            .expect_err("the test endpoint answers");
        assert_ne!(
            error.code(),
            "policy_denied",
            "a call with no gate was refused: {}",
            error.message()
        );
        store.close().await;
    }
}
