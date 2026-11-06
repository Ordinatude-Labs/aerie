//! Shared types for Aerie.
//!
//! This crate holds the pieces that the hub and the agent must agree on:
//! identifiers, the error type, canonical JSON, SHA-256 helpers, log
//! redaction, and the wrapper that keeps a secret out of logs and memory.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod canonical;
pub mod error;
pub mod hash;
pub mod host;
pub mod id;
pub mod persist;
pub mod redact;
pub mod secret;

pub use error::{AerieError, Result};
pub use id::{ConversationId, JobId, MachineId, Nonce, RequestId, UserId, WorkspaceId};
pub use redact::Redactor;
pub use secret::SecretValue;

/// Returns the current time as seconds since the Unix epoch.
///
/// The time is stored as an integer to keep the schema independent of a
/// date and time library.
#[must_use]
pub fn now_unix() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}
