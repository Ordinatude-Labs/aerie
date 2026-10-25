//! Policy modes.
//!
//! A mode controls only R0 and R1. R2 and R3 always need a per-action human
//! approval, and a hard deny list always applies.

use serde::{Deserialize, Serialize};

use crate::risk::RiskClass;

/// How much the policy asks before read and write work.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyMode {
    /// Only read-only commands and reads.
    ReadOnly,
    /// Reads are allowed. R1 writes ask. This is the default.
    #[default]
    AskWrites,
    /// Every R0 and R1 action asks.
    AskAll,
    /// R0 and R1 actions run without an approval.
    AllowAll,
}

impl PolicyMode {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::AskWrites => "ask_writes",
            Self::AskAll => "ask_all",
            Self::AllowAll => "allow_all",
        }
    }

    /// Returns true when the mode lets an R1 action run without an approval.
    #[must_use]
    pub const fn allows_writes_without_approval(self) -> bool {
        matches!(self, Self::AllowAll)
    }

    /// Returns true when the mode permits an R1 action at all.
    #[must_use]
    pub const fn permits_writes(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }

    /// Returns the decision that the mode gives for a read or write class.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when the caller passes an
    /// R2 or R3 class. Those classes never depend on a mode.
    pub fn decide_read_write(self, risk: RiskClass) -> aerie_core::Result<crate::Decision> {
        match (self, risk) {
            (Self::ReadOnly, RiskClass::R0) => Ok(crate::Decision::allow("read-only mode")),
            (Self::ReadOnly, RiskClass::R1) => {
                Ok(crate::Decision::deny("read-only mode blocks writes", false))
            }
            (Self::AskWrites, RiskClass::R0) | (Self::AskAll, RiskClass::R0) => {
                Ok(crate::Decision::allow("read is allowed"))
            }
            (Self::AllowAll, RiskClass::R0 | RiskClass::R1) => {
                Ok(crate::Decision::allow("allow_all mode"))
            }
            (Self::AskWrites | Self::AskAll, RiskClass::R1) => {
                Ok(crate::Decision::ask("write needs an approval", false))
            }
            (_, RiskClass::R2 | RiskClass::R3) => Err(aerie_core::AerieError::Internal(
                "R2 and R3 never depend on a policy mode".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decision;

    #[test]
    fn default_is_ask_writes() {
        assert_eq!(PolicyMode::default(), PolicyMode::AskWrites);
    }

    #[test]
    fn read_only_blocks_writes() {
        assert!(
            PolicyMode::ReadOnly
                .decide_read_write(RiskClass::R0)
                .unwrap()
                .is_allowed()
        );
        assert!(
            !PolicyMode::ReadOnly
                .decide_read_write(RiskClass::R1)
                .unwrap()
                .is_allowed()
        );
        assert!(!PolicyMode::ReadOnly.permits_writes());
    }

    #[test]
    fn ask_writes_asks_for_a_write() {
        assert!(matches!(
            PolicyMode::AskWrites
                .decide_read_write(RiskClass::R1)
                .unwrap(),
            Decision::Ask { .. }
        ));
    }

    #[test]
    fn allow_all_allows_a_write() {
        assert!(
            PolicyMode::AllowAll
                .decide_read_write(RiskClass::R1)
                .unwrap()
                .is_allowed()
        );
    }

    #[test]
    fn destructive_classes_never_depend_on_the_mode() {
        for mode in [
            PolicyMode::ReadOnly,
            PolicyMode::AskWrites,
            PolicyMode::AskAll,
            PolicyMode::AllowAll,
        ] {
            assert!(mode.decide_read_write(RiskClass::R2).is_err());
            assert!(mode.decide_read_write(RiskClass::R3).is_err());
        }
    }

    #[test]
    fn wire_names_round_trip() {
        for mode in [
            PolicyMode::ReadOnly,
            PolicyMode::AskWrites,
            PolicyMode::AskAll,
            PolicyMode::AllowAll,
        ] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.as_str()));
            assert_eq!(serde_json::from_str::<PolicyMode>(&json).unwrap(), mode);
        }
    }
}
