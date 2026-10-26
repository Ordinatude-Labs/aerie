//! The system prompt for one chat turn.
//!
//! The prompt states only the fleet facts that the model may rely on. It holds
//! no secrets, no host names, and no paths.
//!
//! The text is a fixed template. A change to the template changes the bundle
//! hash, so an audit row shows which prompt a turn used.

use aerie_core::Result;

/// The fixed prompt template.
///
/// The placeholders take the fleet facts. The rendering replaces `{fleet}`
/// last, so text inside a hold reason cannot act as a placeholder.
const TEMPLATE: &str = "\
You are the Aerie assistant. You run on an Aerie hub.
You can ask the hub to run commands on an enrolled machine.
A destructive action needs a per-action approval from the operator.
The hub reports {machines} enrolled machines, and {active} of them are active.
{fleet}
The policy version is {policy_version}.
";

/// The facts that the system prompt may state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Facts {
    /// The number of enrolled machines.
    pub machines: usize,
    /// The number of machines with the active status.
    pub active: usize,
    /// The reason that the fleet is on hold, when it is on hold.
    pub fleet_held: Option<String>,
    /// The version of the applied policy bundle.
    pub policy_version: String,
}

/// Returns the system prompt with the facts substituted.
#[must_use]
pub fn system(facts: &Facts) -> String {
    let fleet = match &facts.fleet_held {
        Some(reason) => format!("The fleet is on hold. Reason: {reason}"),
        None => "The fleet is not on hold.".to_owned(),
    };
    TEMPLATE
        .replace("{machines}", &facts.machines.to_string())
        .replace("{active}", &facts.active.to_string())
        .replace("{policy_version}", &facts.policy_version)
        .replace("{fleet}", &fleet)
}

/// Returns the SHA-256 of the template, in lowercase hex.
///
/// A caller writes the value to the audit row, so a prompt change is visible.
///
/// # Errors
///
/// Reserved for a future template store. The template is currently a constant,
/// so the call does not fail.
pub fn bundle_hash() -> Result<String> {
    Ok(aerie_core::hash::sha256_hex(TEMPLATE.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            machines: 3,
            active: 2,
            fleet_held: None,
            policy_version: "1.0.0".to_owned(),
        }
    }

    #[test]
    fn the_text_holds_each_fact() {
        let text = system(&facts());
        assert!(text.contains("3 enrolled machines"), "{text}");
        assert!(text.contains("2 of them are active"), "{text}");
        assert!(text.contains("1.0.0"), "{text}");
        assert!(text.contains("Aerie hub"), "{text}");
        assert!(text.contains("per-action approval"), "{text}");
    }

    #[test]
    fn a_held_fleet_names_the_reason() {
        let held = Facts {
            fleet_held: Some("operator stopped the fleet".to_owned()),
            ..facts()
        };
        let text = system(&held);
        assert!(text.contains("on hold"), "{text}");
        assert!(text.contains("operator stopped the fleet"), "{text}");
    }

    #[test]
    fn a_not_held_fleet_does_not_claim_a_hold() {
        let text = system(&facts());
        assert!(text.contains("not on hold"), "{text}");
        assert!(!text.contains("is on hold"), "{text}");
        assert!(!text.contains("Reason:"), "{text}");
    }

    #[test]
    fn the_bundle_hash_is_a_sha256_in_hex() {
        let hash = bundle_hash().unwrap();
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{hash}");
    }
}
