//! The one-time enrolment receipt.
//!
//! This frame is the one place where a secret crosses the wire. It travels as a
//! single text frame immediately after the upgrade, before the first envelope,
//! and only when the agent authenticated with a one-time token.
//!
//! Two rules keep it from leaking:
//!
//! - The `Debug` implementation is hand written and prints nothing useful, so a
//!   stray `{:?}` in a log cannot publish a secret.
//! - The hub sends it once, on the enrolment connection. A returning agent never
//!   receives it, because the hub keeps no copy of the plaintext.

use aerie_core::{AerieError, MachineId, Result};
use serde::{Deserialize, Serialize};

/// The secret and the identifier that the hub assigns at enrolment.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnrolmentReceipt {
    /// The machine identifier.
    pub machine_id: MachineId,
    /// The 32-byte machine secret, in lowercase hex.
    pub secret: String,
}

impl std::fmt::Debug for EnrolmentReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrolmentReceipt")
            .field("machine_id", &self.machine_id)
            .field("secret", &"[redacted]")
            .finish()
    }
}

impl EnrolmentReceipt {
    /// Encodes the receipt as the text frame that the hub sends.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Protocol`] on a serialization failure.
    pub fn to_frame(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| AerieError::Protocol(e.to_string()))
    }

    /// Decodes a receipt frame.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Protocol`] when the frame is not a receipt.
    pub fn from_frame(text: &str) -> Result<Self> {
        serde_json::from_str(text).map_err(|e| AerieError::Protocol(format!("receipt: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_round_trips() {
        let receipt = EnrolmentReceipt {
            machine_id: MachineId::new(),
            secret: "ab".repeat(32),
        };
        let text = receipt.to_frame().unwrap();
        assert_eq!(EnrolmentReceipt::from_frame(&text).unwrap(), receipt);
    }

    #[test]
    fn the_debug_form_hides_the_secret() {
        let receipt = EnrolmentReceipt {
            machine_id: MachineId::new(),
            secret: "ab".repeat(32),
        };
        let text = format!("{receipt:?}");
        assert!(text.contains("[redacted]"));
        // The whole secret must be absent, and this is the value that must be absent rather
        // than a four-character piece of it: the machine identifier is a random hex string,
        // and "abab" appears in one by chance about once in two thousand runs. An assertion
        // that fails when the secret is safe is a test that reports the wrong problem.
        assert!(
            !text.contains(&receipt.secret),
            "the debug form published the secret: {text}"
        );
        // A prefix would be a leak too, so the first sixteen characters are checked as well.
        assert!(!text.contains(&receipt.secret[..16]), "{text}");
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let text = format!(
            r#"{{"machine_id":"{}","secret":"00","extra":1}}"#,
            MachineId::new()
        );
        assert!(EnrolmentReceipt::from_frame(&text).is_err());
    }
}
