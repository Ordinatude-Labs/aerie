//! Protocol version and compatibility.

use serde::{Deserialize, Serialize};

/// The protocol version that this build speaks.
///
/// Version 1.1 adds the optional approval grant to `JobStart`, 1.2 adds the
/// optional reason to `JobExit`, and 1.3 adds the optional container request to
/// `JobStart`. Every field is additive, so a newer hub works with an older agent,
/// and the older side never sees a field it rejects.
///
/// Version 2.0 replaces the grant payload with the Ed25519 `ApprovalGrant` and
/// adds the approval key identifier to `Welcome`. A replacement is not an
/// addition: a 1.x agent rejects the new grant, so the major number moves and
/// both sides refuse each other at the hello instead of failing mid-session on
/// a frame neither can parse.
///
/// Version 2.1 adds `persist.status` and `persist.grants`: the report of a
/// pending persistence change, and the approvals for it. The pair is additive,
/// and the agent sends the report before the hub can answer, so a 2.0 agent
/// never receives a frame it cannot parse.
///
/// Version 2.2 adds `secret.request`, `secret.answer`, and `secret.used`: the exchange that
/// carries a secret the owner allowed into one job's child process, once. The agent speaks
/// first, and every field is additive.
///
/// Version 2.3 adds `capture.state`: the agent tells the hub that a capture is running on the
/// machine, so the interface can show a banner while a screen, a microphone, or a camera is being
/// read. The agent speaks, and every field is additive.
///
/// Version 2.4 adds the optional change summary to `persist.status`: line counts and line classes
/// for a protected file that differs, so an approver sees more than a hash and still sees no
/// content. The field is additive and optional, and an agent that omits it is answered normally.
///
/// Version 2.5 adds the kept history to `persist.status`: the baselines a machine replaced, each
/// with its hash and the approval that replaced it, so an owner can choose one to roll back to.
/// The copies stay on the machine. The field is additive and optional.
///
/// Version 2.6 adds the optional subtask to `JobStart` and the optional subtask identifier to
/// `SecretRequest`: a subtask that needs a secret runs as a job, and the lease names the subtask
/// that asked. Both fields are additive and optional; an agent that predates them sends no
/// subtask, which is an ordinary job.
///
/// An additive bump is not free in the other direction. [`Version::is_compatible_with`]
/// refuses a peer whose minor is newer, because that peer may send a field this
/// side rejects, so a 2.0 agent refuses a 2.1 hub at the hello. The order of a
/// rolling upgrade is therefore the agents first, and then the hub.
pub const PROTOCOL_VERSION: Version = Version::new(2, 6);

/// A protocol version.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    /// The major number. A different major number is not compatible.
    pub major: u16,
    /// The minor number. A newer minor number adds fields.
    pub minor: u16,
}

impl Version {
    /// Creates a version.
    #[must_use]
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }

    /// Returns true when this side can talk to the other side.
    ///
    /// The major numbers must match. The other minor number must not be newer,
    /// because a newer side can send a field that this side rejects.
    #[must_use]
    pub const fn is_compatible_with(&self, other: &Self) -> bool {
        self.major == other.major && other.minor <= self.minor
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_speaks_the_version_it_documents() {
        assert_eq!(PROTOCOL_VERSION, Version::new(2, 6));
    }

    #[test]
    fn same_version_is_compatible() {
        assert!(PROTOCOL_VERSION.is_compatible_with(&PROTOCOL_VERSION));
    }

    #[test]
    fn older_peer_minor_is_compatible() {
        assert!(Version::new(1, 2).is_compatible_with(&Version::new(1, 1)));
    }

    #[test]
    fn newer_peer_minor_is_refused() {
        assert!(!Version::new(1, 1).is_compatible_with(&Version::new(1, 2)));
    }

    #[test]
    fn different_major_is_refused() {
        assert!(!Version::new(2, 0).is_compatible_with(&Version::new(1, 0)));
        assert!(!Version::new(1, 0).is_compatible_with(&Version::new(2, 0)));
    }

    #[test]
    fn display_is_dotted() {
        assert_eq!(Version::new(1, 0).to_string(), "1.0");
    }
}
