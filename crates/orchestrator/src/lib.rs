//! Planner loop, tools, and subagents.
//!
//! Phase 0 records the run context: which policy bundle version and which
//! prompt bundle version produced a result. Every run carries both, so a later
//! change to either bundle is attributable.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use aerie_core::ConversationId;
use aerie_policy::CapabilitySet;
use serde::{Deserialize, Serialize};

/// The facts that a run pins before it starts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunContext {
    /// The conversation.
    pub conversation_id: ConversationId,
    /// The policy bundle identifier.
    pub policy_bundle: String,
    /// The policy bundle version.
    pub policy_bundle_version: String,
    /// The policy bundle hash.
    pub policy_bundle_sha256: String,
    /// The prompt bundle identifier.
    pub prompt_bundle: String,
    /// The prompt bundle version.
    pub prompt_bundle_version: String,
    /// The prompt bundle hash.
    pub prompt_bundle_sha256: String,
    /// The capability set that the run may use.
    pub capabilities: CapabilitySet,
}

impl RunContext {
    /// Returns true when the run records both bundle versions.
    ///
    /// A run without a version cannot be audited, so the hub refuses to start
    /// one.
    #[must_use]
    pub fn is_auditable(&self) -> bool {
        !self.policy_bundle_version.is_empty()
            && !self.policy_bundle_sha256.is_empty()
            && !self.prompt_bundle_version.is_empty()
            && !self.prompt_bundle_sha256.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> RunContext {
        RunContext {
            conversation_id: ConversationId::new(),
            policy_bundle: "default".to_owned(),
            policy_bundle_version: "1.0.0".to_owned(),
            policy_bundle_sha256: "00".to_owned(),
            prompt_bundle: "planner".to_owned(),
            prompt_bundle_version: "1.0.0".to_owned(),
            prompt_bundle_sha256: "00".to_owned(),
            capabilities: CapabilitySet::baseline(),
        }
    }

    #[test]
    fn a_versioned_run_is_auditable() {
        assert!(context().is_auditable());
    }

    #[test]
    fn a_run_without_a_version_is_refused() {
        let mut run = context();
        run.prompt_bundle_version = String::new();
        assert!(!run.is_auditable());
    }
}
