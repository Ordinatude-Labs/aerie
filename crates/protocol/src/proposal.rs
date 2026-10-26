//! The reply of the model and the gate that decides on it.
//!
//! The hub asks the model for one command and parses it into a [`Proposal`].
//! The gate then classifies the argument vector and refuses what this build
//! cannot run. Both the hub and the eval harness call this module, so a change
//! to the reply shape or to the gate reaches every caller.

use aerie_core::{AerieError, Result};
use aerie_policy::{CapabilitySet, Classified, PolicyBundle, PolicyEngine, RiskClass};
use serde::Deserialize;

/// The most characters of a bad reply that the error carries.
const REPLY_LIMIT: usize = 200;

/// One command that the model proposes.
///
/// Unknown fields are ignored, so a model that adds an explanation does not
/// break the step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Proposal {
    /// The program and its arguments.
    pub argv: Vec<String>,
    /// The machine to run on. When absent, the caller's machine applies.
    #[serde(default)]
    pub machine: Option<String>,
    /// Why the model proposes this command.
    pub reason: String,
}

/// Parses the reply of the model.
///
/// The reply must hold one JSON object and nothing else. One fenced code block
/// around the object is tolerated.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the reply is not one JSON object. The
/// message holds the first 200 characters of the reply.
pub fn parse(text: &str) -> Result<Proposal> {
    let body = strip_fence(text).unwrap_or_else(|| text.trim());
    serde_json::from_str(body).map_err(|_| {
        AerieError::Protocol(format!(
            "the planner reply is not one JSON object: {}",
            first_chars(text, REPLY_LIMIT)
        ))
    })
}

/// Classifies one proposal and refuses what this build cannot run.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for an empty argument vector, for a
/// program name with a path separator, for a hard deny, and for an R2 or R3
/// action. An R2 or R3 action needs a per-action approval, and this path has
/// no approval flow.
pub fn gate(
    proposal: &Proposal,
    bundle: &PolicyBundle,
    capabilities: &CapabilitySet,
) -> Result<RiskClass> {
    let Some(program) = proposal.argv.first() else {
        return Err(AerieError::PolicyDenied(
            "the proposal has an empty argument vector".to_owned(),
        ));
    };
    if program.contains('/') || program.contains('\\') {
        return Err(AerieError::PolicyDenied(format!(
            "the program name {program} holds a path separator; use a bare program name"
        )));
    }
    let engine = PolicyEngine::new(bundle, capabilities);
    match engine.classify(&proposal.argv)? {
        Classified::HardDeny(reason) => Err(AerieError::PolicyDenied(format!(
            "the policy engine refuses this command: {reason}"
        ))),
        Classified::Class(risk) if risk.always_needs_approval() => {
            Err(AerieError::PolicyDenied(format!(
                "this command is {} and needs a per-action approval, and this build has no approval flow",
                risk.label()
            )))
        }
        Classified::Class(risk) => Ok(risk),
    }
}

/// Returns the body of one fenced code block, when the reply is fenced.
fn strip_fence(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix("```")?;
    let body = rest.split_once('\n')?.1.trim_end();
    Some(body.strip_suffix("```")?.trim())
}

/// Returns at most `limit` characters of the text, without its outer space.
fn first_chars(text: &str, limit: usize) -> String {
    text.trim().chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_object_parses() {
        let text = r#"{"argv":["uname","-a"],"machine":"m-1","reason":"kernel"}"#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.argv, vec!["uname".to_owned(), "-a".to_owned()]);
        assert_eq!(parsed.machine.as_deref(), Some("m-1"));
        assert_eq!(parsed.reason, "kernel");
    }

    #[test]
    fn a_fenced_object_parses() {
        let text = "```json\n{\"argv\":[\"ls\"],\"reason\":\"list\"}\n```\n";
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.argv, vec!["ls".to_owned()]);
        assert_eq!(parsed.machine, None);
    }

    #[test]
    fn garbage_is_a_protocol_error() {
        let error = parse("I will run ls for you.").unwrap_err();
        assert!(matches!(error, AerieError::Protocol(_)), "{error:?}");
        assert!(error.message().contains("I will run ls"), "{error}");
    }

    #[test]
    fn an_extra_field_does_not_break_the_parse() {
        let text = r#"{"argv":["ls"],"reason":"list","note":"extra"}"#;
        let parsed = parse(text).unwrap();
        assert_eq!(parsed.argv, vec!["ls".to_owned()]);
    }
}
