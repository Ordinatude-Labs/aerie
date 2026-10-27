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

// The orchestrator is the caller. Until it lands, the command line is the only
// caller, so the module allows dead code rather than pretending it is reachable.
#![allow(dead_code)]

use std::sync::OnceLock;
use std::time::Instant;

use aerie_core::Result;
use aerie_llm::{Config, Message};
use serde_json::json;
use sqlx::SqlitePool;

use crate::broker::{Broker, InstanceKey, Pace};

/// The pool that receives the audit rows for provider calls.
///
/// [`Context`] has no pool field, and adding one needs a change to the command
/// line constructors that this change does not make, so the hub listener
/// installs the pool once at startup.
static AUDIT_POOL: OnceLock<SqlitePool> = OnceLock::new();

/// Installs the pool that provider calls write their audit rows to.
///
/// The hub listener calls this once at startup. A second call keeps the first
/// pool, because the audit chain needs one writer per process.
pub fn set_audit_pool(pool: SqlitePool) {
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
pub async fn call_with_usage(
    context: &Context<'_>,
    messages: &[Message],
) -> Result<(String, aerie_llm::TokenUsage)> {
    let started = Instant::now();
    let result = async {
        let _permit = context.broker.admit(&context.key, context.pace).await?;
        aerie_llm::client::complete_with_usage(&context.config, messages).await
    }
    .await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    audit(
        &context.config.model,
        duration_ms,
        result.is_ok(),
        result.as_ref().ok().map(|(_, usage)| *usage),
    )
    .await;
    result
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
    let started = Instant::now();
    let result = async {
        let _permit = context.broker.admit(&context.key, context.pace).await?;
        aerie_llm::embed(&context.config, input).await
    }
    .await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    audit(&context.config.model, duration_ms, result.is_ok(), None).await;
    result
}

/// Appends one `provider.call` audit row.
///
/// A call with no installed pool writes no row. A failed row write is a
/// warning, so a provider reply is not lost because the audit log is busy.
async fn audit(model: &str, duration_ms: u64, ok: bool, usage: Option<aerie_llm::TokenUsage>) {
    let Some(pool) = AUDIT_POOL.get() else {
        return;
    };
    let usage = usage.unwrap_or_default();
    let detail = json!({
        "model": model,
        "duration_ms": duration_ms,
        "ok": ok,
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
    });
    if let Err(error) = aerie_store::append_audit(pool, None, None, "provider.call", &detail).await
    {
        tracing::warn!(%error, "cannot write the provider audit row");
    }
}
