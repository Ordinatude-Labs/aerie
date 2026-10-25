//! The policy decision.

use serde::{Deserialize, Serialize};

/// What the policy says about one action.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum Decision {
    /// The action may run.
    Allow {
        /// Why the policy allowed it.
        reason: String,
    },
    /// The action needs a human decision.
    Ask {
        /// Why the policy asks.
        reason: String,
        /// True when the user must complete step-up authentication.
        step_up: bool,
    },
    /// The action is refused.
    Deny {
        /// Why the policy refused it.
        reason: String,
        /// True when no policy mode or approval can override the refusal.
        non_overridable: bool,
    },
}

impl Decision {
    /// Returns an allow decision.
    #[must_use]
    pub fn allow(reason: impl Into<String>) -> Self {
        Self::Allow {
            reason: reason.into(),
        }
    }

    /// Returns an ask decision.
    #[must_use]
    pub fn ask(reason: impl Into<String>, step_up: bool) -> Self {
        Self::Ask {
            reason: reason.into(),
            step_up,
        }
    }

    /// Returns a deny decision.
    #[must_use]
    pub fn deny(reason: impl Into<String>, non_overridable: bool) -> Self {
        Self::Deny {
            reason: reason.into(),
            non_overridable,
        }
    }

    /// Returns true only for an allow decision.
    ///
    /// An ask decision is not an allow. The caller must stop and wait.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    /// Returns true for a deny decision.
    #[must_use]
    pub const fn is_denied(&self) -> bool {
        matches!(self, Self::Deny { .. })
    }

    /// Returns true when the decision stops the action until a user answers.
    #[must_use]
    pub const fn needs_human(&self) -> bool {
        matches!(self, Self::Ask { .. })
    }

    /// Returns the reason text.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::Allow { reason } | Self::Ask { reason, .. } | Self::Deny { reason, .. } => reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_is_not_allow() {
        let decision = Decision::ask("needs approval", true);
        assert!(!decision.is_allowed());
        assert!(decision.needs_human());
        assert!(!decision.is_denied());
    }

    #[test]
    fn deny_is_sticky() {
        let decision = Decision::deny("non-overridable", true);
        assert!(decision.is_denied());
        assert!(!decision.is_allowed());
    }

    #[test]
    fn json_shape_is_tagged() {
        let json = serde_json::to_string(&Decision::allow("ok")).unwrap();
        assert_eq!(json, r#"{"decision":"allow","reason":"ok"}"#);
    }
}
