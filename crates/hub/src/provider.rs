//! The provider call path.
//!
//! A worker never calls a provider directly. It takes an admission slot from
//! the broker for the instance, and the broker paces the call. A full queue
//! returns [`aerie_core::AerieError::Busy`], so the caller can choose another
//! instance or another model.

// The orchestrator is the caller. Until it lands, the command line is the only
// caller, so the module allows dead code rather than pretending it is reachable.
#![allow(dead_code)]

use aerie_core::Result;
use aerie_llm::{Config, Message};

use crate::broker::{Broker, InstanceKey, Pace};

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
    let _permit = context.broker.admit(&context.key, context.pace).await?;
    aerie_llm::complete(&context.config, messages).await
}
