//! Identifier newtypes.
//!
//! Every identifier wraps a UUID so that a machine ID cannot be passed where a
//! job ID belongs. The serde form is the plain UUID string.

use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

macro_rules! id_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Creates a random identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// Creates an identifier from a UUID.
            #[must_use]
            pub const fn from_uuid(value: Uuid) -> Self {
                Self(value)
            }

            /// Returns the inner UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }

            /// Parses an identifier from a string.
            ///
            /// # Errors
            ///
            /// Returns [`crate::AerieError::Invalid`] when the text is not a UUID.
            pub fn parse(value: &str) -> crate::Result<Self> {
                Uuid::parse_str(value)
                    .map(Self)
                    .map_err(|e| crate::AerieError::Invalid(format!("invalid id: {e}")))
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    UserId,
    "The single owner account. Version 2 adds more users."
);
id_type!(
    WorkspaceId,
    "The default workspace. Version 1 has exactly one."
);
id_type!(MachineId, "An enrolled machine.");
id_type!(JobId, "One job on one machine.");
id_type!(ConversationId, "One conversation with a bot.");
id_type!(RequestId, "Correlates a request with its response.");
id_type!(Nonce, "A single-use value in an approval grant.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_json() {
        let id = MachineId::new();
        let text = serde_json::to_string(&id).unwrap_or_else(|_| String::new());
        assert_eq!(text, format!("\"{id}\""));
        let back: MachineId =
            serde_json::from_str(&text).unwrap_or_else(|_| MachineId::from_uuid(Uuid::nil()));
        assert_eq!(back, id);
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(MachineId::parse("not-a-uuid").is_err());
        let id = MachineId::new();
        assert_eq!(
            MachineId::parse(&id.to_string()).unwrap_or_else(|_| MachineId::from_uuid(Uuid::nil())),
            id
        );
    }
}
