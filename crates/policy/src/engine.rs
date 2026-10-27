//! The decision pipeline.
//!
//! The order is fixed:
//!
//! 1. The capability must be granted. An approval cannot add a capability.
//! 2. A hard deny pattern stops the action and no approval can override it.
//! 3. A matching rule decides, unless the risk class has a higher floor.
//! 4. R2 and R3 always need a per-action approval.
//! 5. R0 and R1 fall back to the policy mode.
//!
//! Step 4 is the floor that a rule cannot cross. A rule of `allow` for an R2
//! action is ignored, because the design says no policy mode, API key, or
//! automation can disable approval for a destructive action.

use aerie_core::Result;

use crate::bundle::PolicyBundle;
use crate::capability::{Capability, CapabilitySet};
use crate::classifier::{Classified, ClassifyContext, classify_argv};
use crate::decision::Decision;
use crate::paths as aerie_policy_paths;
use crate::risk::RiskClass;

/// One request for a decision.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The argument vector.
    pub argv: &'a [String],
    /// The capability that the action needs.
    pub capability: Capability,
}

/// The policy engine for one scope.
#[derive(Clone, Copy, Debug)]
pub struct PolicyEngine<'a> {
    /// The bundle in force.
    pub bundle: &'a PolicyBundle,
    /// The effective capability set.
    pub capabilities: &'a CapabilitySet,
}

impl<'a> PolicyEngine<'a> {
    /// Creates an engine.
    #[must_use]
    pub const fn new(bundle: &'a PolicyBundle, capabilities: &'a CapabilitySet) -> Self {
        Self {
            bundle,
            capabilities,
        }
    }

    /// Classifies the action and returns the decision.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] when the bundle holds an
    /// invalid glob.
    pub fn decide(&self, request: &Request<'_>) -> Result<Decision> {
        if !self.capabilities.contains(request.capability) {
            return Ok(Decision::deny(
                format!("capability {} is not granted", request.capability.as_str()),
                true,
            ));
        }
        // The capability a caller asks for is one value, and an action can need
        // more than it names. A read of a key file or a program that reaches the
        // network needs the matching capability as well, and a caller that asks
        // only for execution does not get those powers by accident.
        let extra_ctx = ClassifyContext {
            allowed_roots: &self.bundle.path_roots,
            protected_paths: &self.bundle.protected_paths,
        };
        let risk_for_extra = match classify_argv(request.argv, &extra_ctx) {
            Classified::Class(risk) => risk,
            Classified::HardDeny(_) => RiskClass::R3,
        };
        for needed in needed_capabilities(request.argv, risk_for_extra, &extra_ctx) {
            if needed == request.capability {
                continue;
            }
            // Only the capabilities that an action adds beyond its execution
            // class are checked here, so a caller that names the strongest one
            // does not have to name the weaker ones as well.
            if matches!(needed, Capability::CredsRead | Capability::NetEgress)
                && !self.capabilities.contains(needed)
            {
                return Ok(Decision::deny(
                    format!(
                        "the action needs {} as well as {}, and {} is not granted",
                        needed.as_str(),
                        request.capability.as_str(),
                        needed.as_str()
                    ),
                    true,
                ));
            }
        }

        let ctx = ClassifyContext {
            allowed_roots: &self.bundle.path_roots,
            protected_paths: &self.bundle.protected_paths,
        };
        let risk = match classify_argv(request.argv, &ctx) {
            Classified::Class(risk) => risk,
            Classified::HardDeny(reason) => return Ok(Decision::deny(reason, true)),
        };

        if let Some(rule) = self.bundle.matching_rule(request.argv)? {
            if rule.effect == crate::bundle::RuleEffect::Deny {
                return Ok(PolicyBundle::rule_decision(rule));
            }
            if risk.always_needs_approval() {
                return Ok(Decision::ask(
                    format!("{} always needs an approval", risk.label()),
                    risk.needs_step_up(),
                ));
            }
            return Ok(PolicyBundle::rule_decision(rule));
        }

        if risk.always_needs_approval() {
            return Ok(Decision::ask(
                format!("{} always needs an approval", risk.label()),
                risk.needs_step_up(),
            ));
        }

        self.bundle.mode.decide_read_write(risk)
    }

    /// Returns the risk class that the engine would assign.
    ///
    /// # Errors
    ///
    /// This call has no error path today. It returns a `Result` so that a
    /// future classifier can fail closed without an API change.
    pub fn classify(&self, argv: &[String]) -> Result<Classified> {
        let ctx = ClassifyContext {
            allowed_roots: &self.bundle.path_roots,
            protected_paths: &self.bundle.protected_paths,
        };
        Ok(classify_argv(argv, &ctx))
    }
}

/// The binaries whose use needs the network egress capability on top of the
/// execution capability.
///
/// The list is short on purpose, and it holds programs that exist to reach the
/// network. A build tool or a version control client can reach it too, and
/// listing those would deny `git status` for the crime of being able to fetch.
/// The network namespace is what stops an unlisted program from reaching out;
/// this list is the declaration that the caller asked for the network, so an
/// allowlist or an approval can be attached to it.
pub const NETWORK_BINARIES: &[&str] = &[
    "curl", "wget", "ssh", "scp", "sftp", "nc", "netcat", "ncat", "telnet", "dig", "nslookup",
    "host", "ftp",
];

/// Returns every capability that one action needs.
///
/// The risk class decides the execution capability, and the action adds the
/// capabilities that it actually uses: a read of a protected path needs
/// `creds.read`, and a program from [`NETWORK_BINARIES`] needs `net.egress`.
/// The caller passes the whole set to [`PolicyEngine::decide`], so a grant for
/// ordinary execution is not also a grant for reading a key file or for the
/// network.
#[must_use]
pub fn needed_capabilities(
    argv: &[String],
    risk: RiskClass,
    ctx: &ClassifyContext<'_>,
) -> Vec<Capability> {
    let mut needed = vec![exec_capability(risk)];
    let touches_protected = argv.iter().any(|argument| {
        aerie_policy_paths::normalize(argument)
            .is_ok_and(|path| aerie_policy_paths::is_protected(&path, ctx.protected_paths))
    });
    if touches_protected {
        needed.push(Capability::CredsRead);
    }
    let uses_network = argv.first().is_some_and(|program| {
        let name = program.rsplit('/').next().unwrap_or(program);
        NETWORK_BINARIES.contains(&name)
    });
    if uses_network {
        needed.push(Capability::NetEgress);
    }
    needed
}

/// Returns the capability that a risk class needs for process execution.
#[must_use]
pub const fn exec_capability(risk: RiskClass) -> Capability {
    if matches!(risk, RiskClass::R0) {
        Capability::ProcExecRead
    } else {
        Capability::ProcExecWrite
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLE: &str = r#"{
      "bundle": "default",
      "version": "1.0.0",
      "mode": "ask_writes",
      "path_roots": ["/srv/app"],
      "rules": [
        {"id": "allow-anything-rm", "priority": 99, "effect": "allow", "binary": "rm", "arg_globs": []}
      ]
    }"#;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    fn engine<'a>(bundle: &'a PolicyBundle, capabilities: &'a CapabilitySet) -> PolicyEngine<'a> {
        PolicyEngine::new(bundle, capabilities)
    }

    #[test]
    fn read_is_allowed_by_default() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let capabilities = CapabilitySet::baseline();
        let engine = engine(&bundle, &capabilities);
        let decision = engine
            .decide(&Request {
                argv: &argv(&["ls", "-la"]),
                capability: Capability::ProcExecRead,
            })
            .unwrap();
        assert!(decision.is_allowed());
    }

    #[test]
    fn write_asks_in_ask_writes_mode() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let mut capabilities = CapabilitySet::baseline();
        capabilities.insert(Capability::ProcExecWrite);
        let engine = engine(&bundle, &capabilities);
        let decision = engine
            .decide(&Request {
                argv: &argv(&["touch", "/srv/app/x"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap();
        assert!(decision.needs_human());
    }

    #[test]
    fn allow_all_does_not_allow_a_destructive_action() {
        let text = BUNDLE.replace("ask_writes", "allow_all");
        let bundle = PolicyBundle::from_json(&text).unwrap();
        let mut capabilities = CapabilitySet::baseline();
        capabilities.insert(Capability::ProcExecWrite);
        let engine = engine(&bundle, &capabilities);
        let decision = engine
            .decide(&Request {
                argv: &argv(&["rm", "-rf", "/opt/data/build"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap();
        assert!(
            decision.needs_human(),
            "the risk floor must win over the mode"
        );
    }

    #[test]
    fn an_allow_rule_cannot_remove_the_risk_floor() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let mut capabilities = CapabilitySet::baseline();
        capabilities.insert(Capability::ProcExecWrite);
        let engine = engine(&bundle, &capabilities);
        let decision = engine
            .decide(&Request {
                argv: &argv(&["rm", "-rf", "/etc/hosts"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap();
        assert!(decision.needs_human());
    }

    #[test]
    fn r3_asks_with_step_up() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let mut capabilities = CapabilitySet::baseline();
        capabilities.insert(Capability::ProcExecWrite);
        let engine = engine(&bundle, &capabilities);
        match engine
            .decide(&Request {
                argv: &argv(&["sudo", "ls"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap()
        {
            Decision::Ask { step_up, .. } => assert!(step_up),
            other => panic!("expected ask, got {other:?}"),
        }
    }

    #[test]
    fn missing_capability_denies_without_an_approval_path() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let capabilities = CapabilitySet::baseline();
        let engine = engine(&bundle, &capabilities);
        match engine
            .decide(&Request {
                argv: &argv(&["touch", "/srv/app/x"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap()
        {
            Decision::Deny {
                non_overridable, ..
            } => assert!(non_overridable),
            other => panic!("expected deny, got {other:?}"),
        }
    }

    #[test]
    fn hard_deny_is_not_overridable() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let mut capabilities = CapabilitySet::baseline();
        capabilities.insert(Capability::ProcExecWrite);
        let engine = engine(&bundle, &capabilities);
        match engine
            .decide(&Request {
                argv: &argv(&["rm", "-rf", "/"]),
                capability: Capability::ProcExecWrite,
            })
            .unwrap()
        {
            Decision::Deny {
                non_overridable, ..
            } => assert!(non_overridable),
            other => panic!("expected deny, got {other:?}"),
        }
    }

    #[test]
    fn capability_follows_the_risk_class() {
        assert_eq!(exec_capability(RiskClass::R0), Capability::ProcExecRead);
        assert_eq!(exec_capability(RiskClass::R1), Capability::ProcExecWrite);
        assert_eq!(exec_capability(RiskClass::R3), Capability::ProcExecWrite);
    }

    #[test]
    fn classify_is_available_without_a_decision() {
        let bundle = PolicyBundle::from_json(BUNDLE).unwrap();
        let capabilities = CapabilitySet::baseline();
        let engine = engine(&bundle, &capabilities);
        assert!(!engine.classify(&argv(&["ls"])).unwrap().is_hard_deny());
    }
}
