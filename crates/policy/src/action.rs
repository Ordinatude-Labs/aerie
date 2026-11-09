//! The canonical action descriptor and its hash.
//!
//! The user approves one exact action. The descriptor holds every fact that
//! changes the effect of the action, so a change to any of them invalidates the
//! approval. The hub hashes the canonical JSON and signs the grant over that
//! hash. The agent rebuilds the descriptor, hashes it again, and compares.

use aerie_core::{MachineId, Nonce, Result, UserId};
use serde::{Deserialize, Serialize};

use crate::risk::RiskClass;

/// Network access for one job.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Loopback only. No DNS. This is the default.
    #[default]
    None,
    /// The hub address and port only.
    Hub,
    /// The hosts and ports in the approved allowlist.
    Allowlist,
    /// The machine's own egress: no namespace rules, nothing narrowed.
    ///
    /// It exists because a **container** has no in-between. A job in a container either has no
    /// interface or the runtime's own network, and "hub only" and "these three hosts" are rules a
    /// namespace inside the container would have to make — rules an arbitrary image cannot be given.
    /// So the container's choice is off or on, and `on` is this: the interface it would have had
    /// anyway, with the container's other limits untouched.
    Full,
}

/// One action that a user can approve or refuse.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionDescriptor {
    /// The machine that runs the action.
    pub machine_id: MachineId,
    /// The user who requested the action.
    pub user_id: UserId,
    /// The tool name, for example `proc.exec`.
    pub tool: String,
    /// The canonical arguments. The agent re-reads the fields that change the
    /// effect, for example the command vector and the working directory.
    pub arguments: serde_json::Value,
    /// The working directory.
    pub cwd: String,
    /// The SHA-256 of the sorted environment, in hex.
    pub env_hash: String,
    /// The network policy.
    pub network_policy: NetworkPolicy,
    /// The risk class.
    pub risk_class: RiskClass,
    /// A single-use value. It stops a replay of the grant.
    pub nonce: Nonce,
    /// When the user asked, in Unix seconds.
    pub requested_at: i64,
}

impl ActionDescriptor {
    /// Returns the SHA-256 of the canonical JSON form, in hex.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] when a number in the
    /// arguments cannot be represented.
    pub fn sha256_hex(&self) -> Result<String> {
        let value = serde_json::to_value(self)
            .map_err(|e| aerie_core::AerieError::Internal(format!("action descriptor: {e}")))?;
        aerie_core::canonical::canonical_sha256_hex(&value)
    }
}

/// Returns the SHA-256 of the environment map, in hex.
///
/// The hash covers the sorted keys and values. The hub never sends the raw
/// environment of its own process.
#[must_use]
pub fn env_hash(env: &std::collections::BTreeMap<String, String>) -> String {
    let mut joined = String::new();
    for (key, value) in env {
        joined.push_str(key);
        joined.push('=');
        joined.push_str(value);
        joined.push('\n');
    }
    aerie_core::hash::sha256_hex(joined.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor() -> ActionDescriptor {
        ActionDescriptor {
            machine_id: MachineId::new(),
            user_id: UserId::new(),
            tool: "proc.exec".to_owned(),
            arguments: serde_json::json!({"argv": ["ls", "-la"]}),
            cwd: "/srv/app".to_owned(),
            env_hash: env_hash(&std::collections::BTreeMap::new()),
            network_policy: NetworkPolicy::None,
            risk_class: RiskClass::R0,
            nonce: Nonce::new(),
            requested_at: 1,
        }
    }

    #[test]
    fn hash_is_stable() {
        let action = descriptor();
        assert_eq!(action.sha256_hex().unwrap(), action.sha256_hex().unwrap());
        assert_eq!(action.sha256_hex().unwrap().len(), 64);
    }

    #[test]
    fn argument_key_order_does_not_change_the_hash() {
        let mut a = descriptor();
        a.arguments = serde_json::json!({"a": 1, "b": 2});
        let mut b = descriptor();
        b.nonce = a.nonce;
        b.machine_id = a.machine_id;
        b.user_id = a.user_id;
        b.requested_at = a.requested_at;
        b.arguments = serde_json::json!({"b": 2, "a": 1});
        assert_eq!(a.sha256_hex().unwrap(), b.sha256_hex().unwrap());
    }

    #[test]
    fn every_effect_field_changes_the_hash() {
        let base = descriptor();
        let base_hash = base.sha256_hex().unwrap();

        let mut command = base.clone();
        command.arguments = serde_json::json!({"argv": ["ls", "-l"]});
        assert_ne!(command.sha256_hex().unwrap(), base_hash);

        let mut cwd = base.clone();
        cwd.cwd = "/tmp".to_owned();
        assert_ne!(cwd.sha256_hex().unwrap(), base_hash);

        let mut env = base.clone();
        let mut map = std::collections::BTreeMap::new();
        map.insert("A".to_owned(), "1".to_owned());
        env.env_hash = env_hash(&map);
        assert_ne!(env.sha256_hex().unwrap(), base_hash);

        let mut network = base.clone();
        network.network_policy = NetworkPolicy::Allowlist;
        assert_ne!(network.sha256_hex().unwrap(), base_hash);

        let mut risk = base.clone();
        risk.risk_class = RiskClass::R3;
        assert_ne!(risk.sha256_hex().unwrap(), base_hash);

        let mut machine = base.clone();
        machine.machine_id = MachineId::new();
        assert_ne!(machine.sha256_hex().unwrap(), base_hash);
    }

    #[test]
    fn env_hash_is_order_independent() {
        let mut a = std::collections::BTreeMap::new();
        a.insert("B".to_owned(), "2".to_owned());
        a.insert("A".to_owned(), "1".to_owned());
        let mut b = std::collections::BTreeMap::new();
        b.insert("A".to_owned(), "1".to_owned());
        b.insert("B".to_owned(), "2".to_owned());
        assert_eq!(env_hash(&a), env_hash(&b));
    }

    #[test]
    fn default_network_is_none() {
        assert_eq!(NetworkPolicy::default(), NetworkPolicy::None);
    }
}
