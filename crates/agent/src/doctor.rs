//! The self-check and the policy explanation.
//!
//! The check proves that the agent can start: the config parses, the data
//! directory is private, the bundle is valid, and the capability baseline is
//! the expected one.

use std::path::Path;

use aerie_core::{AerieError, Result};
use aerie_policy::{PolicyBundle, PolicyEngine, Request};

use aerie_installer::doctor::{Finding, Report};

use crate::config::{AgentConfig, AgentMode};
use crate::sandbox::{self, Enforcement};

/// The policy bundle that ships with this build.
///
/// The bundle carries a version and a hash, so a run can record it.
pub const DEFAULT_POLICY_BUNDLE: &str = include_str!("../../../bundles/policy/default-1.1.0.json");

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
    check_data_dir(config.data_dir.as_deref(), config.mode)?;
    let probe = crate::egress::probe();
    if config.egress == crate::egress::EgressMode::Netns && !probe.isolated {
        tracing::warn!(
            egress = config.egress.as_str(),
            reason = %probe.reason,
            "a job will be refused on this machine"
        );
    }
    // The approval key is the whole answer to "may this machine start an R2
    // job". A machine with none refuses every approval, so the check says which
    // key it holds instead of leaving that to a refused job.
    let pinned = match config.data_dir.as_deref() {
        Some(dir) => crate::pinned::load(dir)?,
        None => None,
    };
    match &pinned {
        Some(key) => {
            let fingerprint = key.verifying_key()?.to_bytes();
            tracing::info!(
                approval_key = %key.key_id,
                approval_fingerprint = %aerie_core::hash::hex_encode(&fingerprint[..8]),
                approval_scheme = "ed25519",
                "this machine verifies an approval with a pinned public key and holds no private key"
            );
        }
        None => tracing::warn!(
            "this machine has pinned no approval key; it will refuse every R2 and R3 job until it \
             connects to its hub once"
        ),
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

/// Runs the checks and returns the report.
///
/// It changes nothing and it needs no secret. The exit code is the contract:
/// zero when no check failed, one when one did.
pub fn doctor(config_path: Option<&Path>) -> Result<Report> {
    let mut report = Report::new();

    let config = match AgentConfig::load(config_path) {
        Ok(config) => {
            report.push(Finding::pass("config", "the config file is valid"));
            config
        }
        Err(error) => {
            report.push(Finding::fail(
                "config",
                error.message(),
                "fix the config file; `aerie-agent check` prints the same error",
            ));
            return Ok(report);
        }
    };

    check_mode(&mut report, &config);
    check_values(&mut report, &config);
    check_sandbox(&mut report);
    check_clients(&mut report, &config);
    check_data_directory(&mut report, &config);
    report.push(service_user(&config));
    check_identity(&mut report, &config);
    check_kill_switch(&mut report, &config);
    check_egress(&mut report, &config);
    check_containers(&mut report, &config);
    check_roots(&mut report, &config);
    check_policy_bundle(&mut report)?;

    Ok(report)
}

/// Reports the mode, and a root that is too wide for hardened mode.
fn check_mode(report: &mut Report, config: &AgentConfig) {
    report.push(Finding::pass(
        "mode",
        &format!("{} mode", config.mode.as_str()),
    ));
    if config.mode == AgentMode::Hardened && !config.allowed_roots.is_empty() {
        for root in &config.allowed_roots {
            let trimmed = root.trim().trim_end_matches('/');
            if trimmed.is_empty() || matches!(trimmed, "/root" | "/home") {
                report.push(Finding::fail(
                    "root-scope",
                    &format!("{root} is too wide for hardened mode"),
                    "name the project directory in allowed_roots",
                ));
                break;
            }
        }
    }
}

/// Reports whether the config values pass validation.
fn check_values(report: &mut Report, config: &AgentConfig) {
    if let Err(error) = config.validate() {
        report.push(Finding::fail(
            "config-values",
            error.message(),
            "a hub URL must use wss:// or loopback",
        ));
    } else {
        report.push(Finding::pass("config-values", "the values pass validation"));
    }
}

/// Reports the sandbox that this build and this kernel give a job.
fn check_sandbox(report: &mut Report) {
    match sandbox::enforcement() {
        Enforcement::Full => report.push(Finding::pass(
            "sandbox",
            "full: no_new_privs and the configured rlimits are enforced",
        )),
        Enforcement::Partial(reason) => report.push(Finding::warn(
            "sandbox",
            reason,
            "install a build with Landlock and seccomp to get the full sandbox",
        )),
        Enforcement::None(reason) => report.push(Finding::warn(
            "sandbox",
            reason,
            "run the agent on Linux to get sandbox limits",
        )),
    }
}

/// Reports every client surface that is on.
///
/// Every client surface is a way into the machine, so each one that is on is named:
/// a report that says "clients are on" hides which door was opened.
fn check_clients(report: &mut Report, config: &AgentConfig) {
    let mut enabled = Vec::new();
    for (flag, name) in [
        (config.clients.pty, "terminals"),
        (config.clients.files, "files"),
        (config.clients.clipboard, "the clipboard"),
        (config.clients.input, "input injection"),
        (config.clients.audio, "audio recording"),
        (config.clients.video, "screen recording"),
    ] {
        if flag {
            enabled.push(name);
        }
    }
    if enabled.is_empty() {
        report.push(Finding::pass("clients", "every client surface is off"));
    } else {
        report.push(Finding::warn(
            "clients",
            &format!("{} are on", enabled.join(", ")),
            "turn it off unless the machine is dedicated",
        ));
    }
}

/// Reports whether the data directory exists and keeps the other users out.
fn check_data_directory(report: &mut Report, config: &AgentConfig) {
    match config.data_dir.as_deref() {
        None => report.push(Finding::warn(
            "data-directory",
            "no data directory is configured",
            "set data_dir, or the agent cannot keep an identity",
        )),
        Some(dir) if !dir.exists() => report.push(Finding::fail(
            "data-directory",
            &format!("{} does not exist", dir.display()),
            "create it with mode 0700 and hand it to the service user",
        )),
        Some(dir) => match mode_of(dir) {
            Some(mode) if private_enough(mode, config.mode) => report.push(Finding::pass(
                "data-directory",
                &format!("{} with mode {mode:o}", dir.display()),
            )),
            Some(mode) => report.push(Finding::fail(
                "data-directory",
                &format!("{} has mode {mode:o}", dir.display()),
                "remove the group and world access from the data directory",
            )),
            None => report.push(Finding::warn(
                "data-directory",
                "the mode cannot be read on this host",
                "",
            )),
        },
    }
}

/// Reports whether this machine holds an identity that can be read.
fn check_identity(report: &mut Report, config: &AgentConfig) {
    if let Some(dir) = config.data_dir.as_deref() {
        let identity = dir.join(crate::transport::IDENTITY_FILE);
        if !identity.exists() {
            report.push(Finding::warn(
                "identity",
                "this machine is not enrolled",
                "run `aerie-agent enrol --hub <url> --token-stdin` with a token from the hub",
            ));
        } else {
            match crate::transport::Identity::load(dir) {
                Ok(identity) => report.push(Finding::pass(
                    "identity",
                    &format!("machine {}", identity.machine_id),
                )),
                Err(error) => report.push(Finding::fail(
                    "identity",
                    error.message(),
                    "an identity file readable by another user must be replaced, not repaired",
                )),
            }
        }
    }
}

/// Reports the state of the local kill switch.
fn check_kill_switch(report: &mut Report, config: &AgentConfig) {
    match config.data_dir.as_deref().map(crate::switch::state) {
        Some(Ok(Some(held))) => report.push(Finding::warn(
            "kill-switch",
            &format!("the local kill switch is engaged: {}", held.reason),
            "run `aerie-agent resume` when the machine is safe to use again",
        )),
        Some(Ok(None)) => report.push(Finding::pass("kill-switch", "the machine takes jobs")),
        Some(Err(error)) => report.push(Finding::fail(
            "kill-switch",
            error.message(),
            "the switch file exists and cannot be read; every job will be refused until it is readable or removed",
        )),
        None => {}
    }
}

/// Reports whether egress isolation works on this host.
fn check_egress(report: &mut Report, config: &AgentConfig) {
    let probe = crate::egress::probe();
    match config.egress {
        crate::egress::EgressMode::Off => report.push(Finding::warn(
            "egress",
            "isolation is off, so a job has the machine's network",
            "set egress to netns; off is for development",
        )),
        crate::egress::EgressMode::Netns if probe.isolated => {
            report.push(Finding::pass("egress", &probe.reason));
        }
        crate::egress::EgressMode::Netns => report.push(Finding::fail(
            "egress",
            &probe.reason,
            "enable unprivileged user namespaces, or every job will be refused",
        )),
    }
}

/// Reports the container runtime and the images the operator allowed.
///
/// A container job needs a runtime on the path and an image the operator has
/// allowed. Both are checked here, because the failure otherwise arrives as a
/// refused job with no hint about the machine.
fn check_containers(report: &mut Report, config: &AgentConfig) {
    if !config.containers.enabled() {
        report.push(Finding::warn(
            "containers",
            "this agent runs no containers",
            "set containers.image and containers.images to let the hub ask for one",
        ));
        return;
    }
    match crate::container::runtime(config) {
        Ok((binary, kind)) => {
            let unpinned: Vec<&str> = config
                .containers
                .images
                .iter()
                .filter(|image| !crate::container::is_pinned(image))
                .map(String::as_str)
                .collect();
            report.push(Finding::pass(
                "containers",
                &format!(
                    "{binary} ({}) runs {}, with {} image(s) allowed",
                    kind.as_str(),
                    config.containers.image.as_deref().unwrap_or(""),
                    config.containers.images.len()
                ),
            ));
            // A tag is a name a registry may move. The digest is the image.
            if !unpinned.is_empty() {
                report.push(Finding::warn(
                    "container-pins",
                    &format!(
                        "{} allowlist entr{} not pinned to a digest: {}",
                        unpinned.len(),
                        if unpinned.len() == 1 { "y is" } else { "ies are" },
                        unpinned.join(", ")
                    ),
                    "run `aerie-agent image <reference>` and paste the result into containers.images",
                ));
            }
        }
        Err(error) => report.push(Finding::fail(
            "containers",
            error.message(),
            "install podman or docker, or remove `containers.image` to leave containers off",
        )),
    }
}

/// Reports whether every allowed root exists.
fn check_roots(report: &mut Report, config: &AgentConfig) {
    if config.allowed_roots.is_empty() {
        report.push(Finding::warn(
            "roots",
            "no allowed roots are configured",
            "a job may read and write anywhere the service user can",
        ));
        return;
    }
    let missing: Vec<&str> = config
        .allowed_roots
        .iter()
        .filter(|root| !Path::new(root).exists())
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        report.push(Finding::pass(
            "roots",
            &format!("{} roots exist", config.allowed_roots.len()),
        ));
    } else {
        report.push(Finding::fail(
            "roots",
            &format!(
                "{} roots are missing: {}",
                missing.len(),
                missing.join(", ")
            ),
            "create the roots, or remove them from the config",
        ));
    }
}

/// Reports whether the built-in policy bundle can be read.
fn check_policy_bundle(report: &mut Report) -> Result<()> {
    match PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE) {
        Ok(bundle) => report.push(Finding::pass(
            "policy-bundle",
            &format!("{} {}", bundle.version, bundle.sha256_hex()?),
        )),
        Err(error) => report.push(Finding::fail(
            "policy-bundle",
            error.message(),
            "the binary is damaged; reinstall it",
        )),
    }
    Ok(())
}

#[cfg(unix)]
fn mode_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode_of(_path: &Path) -> Option<u32> {
    None
}

/// Returns true when the mode keeps the directory from the other users.
///
/// Hardened mode gives the directory to the service group with mode 0750, so
/// the group may read and traverse it. The world gets nothing in either mode.
fn private_enough(mode: u32, agent_mode: AgentMode) -> bool {
    match agent_mode {
        AgentMode::Hardened => mode & 0o027 == 0,
        AgentMode::Standard => mode & 0o077 == 0,
    }
}

/// Returns the finding for the user that runs the agent and owns the data.
fn service_user(config: &AgentConfig) -> Finding {
    let uid = effective_uid();
    if config.mode == AgentMode::Hardened && uid == 0 {
        return Finding::fail(
            "service-user",
            "the agent runs as root in hardened mode",
            "run the agent as the aerie service user",
        );
    }
    let Some(dir) = config.data_dir.as_deref() else {
        return Finding::warn(
            "service-user",
            "no data directory is configured",
            "set data_dir, or the owner cannot be checked",
        );
    };
    match owner_of(dir) {
        Some(owner) if uid != 0 && owner == uid => Finding::pass(
            "service-user",
            &format!("the data directory belongs to uid {uid}"),
        ),
        Some(owner) => Finding::warn(
            "service-user",
            &format!("{} belongs to uid {owner}, not uid {uid}", dir.display()),
            "chown the data directory to the service user",
        ),
        None => Finding::warn(
            "service-user",
            "the data directory owner cannot be read on this host",
            "",
        ),
    }
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(not(unix))]
fn effective_uid() -> u32 {
    0
}

#[cfg(unix)]
fn owner_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|meta| meta.uid())
}

#[cfg(not(unix))]
fn owner_of(_path: &Path) -> Option<u32> {
    None
}

fn check_data_dir(path: Option<&Path>, agent_mode: AgentMode) -> Result<()> {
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
        if !private_enough(mode, agent_mode) {
            return Err(AerieError::Config(format!(
                "the data directory mode is {mode:o}; it must be 0700, or 0750 in hardened mode"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_config_is_one_failed_check() {
        let report = doctor(Some(Path::new("/nonexistent/agent.json"))).expect("a report");
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.failures(), 1);
    }

    #[test]
    fn the_service_user_finding_follows_the_data_directory_owner() {
        let dir = tempfile::tempdir().unwrap();
        let config = AgentConfig {
            data_dir: Some(dir.path().to_path_buf()),
            ..AgentConfig::default()
        };
        let finding = service_user(&config);
        assert_eq!(finding.check.name, "service-user");
        #[cfg(unix)]
        if effective_uid() != 0 {
            assert_eq!(finding.check.state, aerie_installer::preflight::State::Pass);
        }
    }

    #[test]
    fn a_plaintext_hub_url_fails_validation() {
        let config = AgentConfig {
            hub_url: Some("ws://hub.example.dev".to_owned()),
            ..AgentConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn the_default_bundle_is_valid_and_versioned() {
        let bundle = PolicyBundle::from_json(DEFAULT_POLICY_BUNDLE).unwrap();
        assert_eq!(bundle.bundle, "default");
        assert!(!bundle.version.is_empty());
        assert_eq!(bundle.sha256_hex().unwrap().len(), 64);
    }

    #[test]
    fn every_client_surface_that_is_on_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("agent.json");
        std::fs::write(&config, r#"{"data_dir":"/tmp"}"#).unwrap();
        let report = doctor(Some(&config)).unwrap();
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.check.name == "clients")
            .expect("a clients finding");
        assert!(
            finding.check.detail.contains("every client surface is off"),
            "{}",
            finding.check.detail
        );

        std::fs::write(
            &config,
            r#"{"data_dir":"/tmp","clients":{"pty":true,"clipboard":true,"audio":true}}"#,
        )
        .unwrap();
        let report = doctor(Some(&config)).unwrap();
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.check.name == "clients")
            .expect("a clients finding");
        let detail = &finding.check.detail;
        assert!(detail.contains("terminals"), "{detail}");
        assert!(detail.contains("the clipboard"), "{detail}");
        assert!(detail.contains("audio recording"), "{detail}");
        assert!(
            !detail.contains("screen recording"),
            "a flag that is off is not named: {detail}"
        );
    }

    #[test]
    fn the_report_names_the_sandbox_enforcement() {
        let report = doctor(None).unwrap();
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.check.name == "sandbox")
            .unwrap();
        match sandbox::enforcement() {
            Enforcement::Full => {
                assert!(
                    finding.check.detail.contains("full"),
                    "{}",
                    finding.check.detail
                );
            }
            Enforcement::Partial(reason) | Enforcement::None(reason) => {
                assert_eq!(finding.check.detail, reason);
                if cfg!(target_os = "linux") {
                    assert!(reason.contains("setpriv"), "{reason}");
                }
            }
        }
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
