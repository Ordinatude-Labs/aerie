//! The self-check and the policy explanation.
//!
//! The check proves that the agent can start: the config parses, the data
//! directory is private, the bundle is valid, and the capability baseline is
//! the expected one.

use std::path::Path;

use aerie_core::{AerieError, Result};
use aerie_policy::{PolicyBundle, PolicyEngine, Request};

use crate::config::AgentConfig;

/// The policy bundle that ships with this build.
///
/// The bundle carries a version and a hash, so a run can record it.
pub const DEFAULT_POLICY_BUNDLE: &str = include_str!("../../../bundles/policy/default-1.0.0.json");

/// Runs the self-check.
///
/// # Errors
///
/// Returns the first failing check.
pub fn check(config_path: Option<&Path>) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let bundle = PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    check_data_dir(config.data_dir.as_deref())?;
    let probe = crate::egress::probe();
    if config.egress == crate::egress::EgressMode::Netns && !probe.isolated {
        tracing::warn!(
            egress = config.egress.as_str(),
            reason = %probe.reason,
            "a job will be refused on this machine"
        );
    }
    tracing::info!(
        bundle = %bundle.bundle,
        version = %bundle.version,
        sha256 = %bundle.sha256_hex()?,
        capabilities = ?capabilities.names(),
        egress = config.egress.as_str(),
        egress_isolated = probe.isolated,
        "agent check passed"
    );
    Ok(())
}

/// Explains the decision for one command.
///
/// # Errors
///
/// Returns an error when the config or the bundle is not valid.
pub fn explain(config_path: Option<&Path>, argv: &[String]) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let bundle = PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    let engine = PolicyEngine::new(&bundle, &capabilities);
    let classified = engine.classify(argv)?;
    let risk = classified.risk();
    let summary = match &classified {
        aerie_policy::Classified::Class(risk) => format!("class {risk:?}"),
        aerie_policy::Classified::HardDeny(reason) => format!("hard deny: {reason}"),
    };
    tracing::info!(classification = %summary, "classification");
    let decision = engine.decide(&Request {
        argv,
        capability: aerie_policy::exec_capability(risk),
    })?;
    let encoded = serde_json::to_string(&decision)
        .map_err(|e| AerieError::Internal(format!("decision: {e}")))?;
    tracing::info!(decision = %encoded, reason = decision.reason(), "decision");
    Ok(())
}

fn check_data_dir(path: Option<&Path>) -> Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    if !path.exists() {
        return Err(AerieError::Config(format!(
            "the data directory does not exist: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| AerieError::Config(format!("stat data directory: {e}")))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Config(format!(
                "the data directory mode is {mode:o}; it must be 0700"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_bundle_is_valid_and_versioned() {
        let bundle = PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE).unwrap();
        assert_eq!(bundle.bundle, "default");
        assert!(!bundle.version.is_empty());
        assert_eq!(bundle.sha256_hex().unwrap().len(), 64);
    }

    #[test]
    fn check_passes_with_the_default_config() {
        assert!(check(None).is_ok());
    }

    #[test]
    fn an_explanation_does_not_run_anything() {
        let argv = vec!["rm".to_owned(), "-rf".to_owned(), "/".to_owned()];
        assert!(explain(None, &argv).is_ok());
    }
}
