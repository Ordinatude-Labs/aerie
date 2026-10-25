//! Risk classes and their approval rules.

use serde::{Deserialize, Serialize};

/// How much damage an action can do.
///
/// The order matters: `R0 < R1 < R2 < R3`. A composite action takes the
/// highest class of its parts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RiskClass {
    /// Read-only work.
    R0,
    /// A write inside an allowed root.
    R1,
    /// A destructive action.
    R2,
    /// A critical action.
    R3,
}

impl RiskClass {
    /// Returns the higher of two classes.
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        if self >= other { self } else { other }
    }

    /// Returns true when the class always needs a per-action human approval.
    ///
    /// No policy mode changes this. See the security invariants.
    #[must_use]
    pub const fn always_needs_approval(self) -> bool {
        matches!(self, Self::R2 | Self::R3)
    }

    /// Returns true when the class needs step-up authentication.
    #[must_use]
    pub const fn needs_step_up(self) -> bool {
        matches!(self, Self::R3)
    }

    /// Returns the maximum age of an approval grant, in seconds.
    ///
    /// R2 grants last at most 5 minutes. R3 grants last at most 2 minutes.
    #[must_use]
    pub const fn max_grant_secs(self) -> i64 {
        match self {
            Self::R0 | Self::R1 => 300,
            Self::R2 => 300,
            Self::R3 => 120,
        }
    }

    /// Returns the stored name, as the database holds it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::R0 => "R0",
            Self::R1 => "R1",
            Self::R2 => "R2",
            Self::R3 => "R3",
        }
    }

    /// Returns the short label that the UI shows.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::R0 => "read",
            Self::R1 => "write",
            Self::R2 => "destructive",
            Self::R3 => "critical",
        }
    }
}

impl Default for RiskClass {
    /// The safe default for an unknown action.
    fn default() -> Self {
        Self::R2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_is_by_severity() {
        assert!(RiskClass::R0 < RiskClass::R1);
        assert!(RiskClass::R1 < RiskClass::R2);
        assert!(RiskClass::R2 < RiskClass::R3);
        assert_eq!(RiskClass::R1.max(RiskClass::R3), RiskClass::R3);
        assert_eq!(RiskClass::R2.max(RiskClass::R0), RiskClass::R2);
    }

    #[test]
    fn only_r2_and_r3_always_need_approval() {
        assert!(!RiskClass::R0.always_needs_approval());
        assert!(!RiskClass::R1.always_needs_approval());
        assert!(RiskClass::R2.always_needs_approval());
        assert!(RiskClass::R3.always_needs_approval());
    }

    #[test]
    fn only_r3_needs_step_up() {
        assert!(!RiskClass::R2.needs_step_up());
        assert!(RiskClass::R3.needs_step_up());
    }

    #[test]
    fn grant_limits() {
        assert_eq!(RiskClass::R3.max_grant_secs(), 120);
        assert_eq!(RiskClass::R2.max_grant_secs(), 300);
    }

    #[test]
    fn default_is_r2() {
        assert_eq!(RiskClass::default(), RiskClass::R2);
    }

    #[test]
    fn a_class_has_a_stored_name() {
        assert_eq!(RiskClass::R0.as_str(), "R0");
        assert_eq!(RiskClass::R3.as_str(), "R3");
    }
}
