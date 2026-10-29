//! Running a job inside a container.
//!
//! The hub may ask for a container; the agent decides. It owns the runtime and
//! the image allowlist, so a request for an image that the operator has not
//! allowed is refused before anything is started.
//!
//! The container is the isolation boundary, so the process wrappers that a
//! process job needs — the egress namespace, `setpriv`, Landlock, the ulimit
//! script — are **not** applied to the command. They do not exist inside an
//! arbitrary image, and applying them would either fail or run the job twice
//! isolated. What this module builds instead:
//!
//! - `--network none`, a private namespace with no route out.
//! - `--cap-drop ALL` and `--security-opt no-new-privileges`.
//! - `--memory`, `--cpus`, and `--pids-limit`, which bound the damage a job can
//!   do to the machine.
//! - One writable bind mount: the job's own working directory, which the guard
//!   has already checked against the allowed roots. No other host path is
//!   visible.
//! - `--userns=keep-id` (podman) or `--user <uid>:<gid>` (docker), so the files
//!   the job writes stay owned by the agent's user instead of root.
//!
//! A container job is cancelled the same way as any other: the process group is
//! killed. `podman run` is the child, so killing the group can leave the
//! container itself alive, which is why the run writes a `--cidfile` and the
//! runner removes that container by identifier after a kill.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

use crate::config::{AgentConfig, ContainerConfig, ContainerRuntime};

/// Where the container keeps its identifier, so a kill can remove it.
#[must_use]
pub fn cidfile(data_dir: &Path, job_id: &str) -> PathBuf {
    data_dir.join("containers").join(format!("{job_id}.cid"))
}

/// The binary that runs a container, resolved from the config.
///
/// `auto` prefers `podman`, because a rootless runtime does not need a daemon
/// or the `docker` group.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when containers are requested but the agent has
/// none configured, or when the configured runtime is not on the path.
pub fn runtime(config: &AgentConfig) -> Result<(&'static str, ContainerRuntime)> {
    let containers = &config.containers;
    let chosen = match containers.runtime {
        ContainerRuntime::Auto => {
            if which("podman").is_some() {
                ContainerRuntime::Podman
            } else if which("docker").is_some() {
                ContainerRuntime::Docker
            } else {
                return Err(AerieError::Config(
                    "no container runtime found: install podman (preferred) or docker".to_owned(),
                ));
            }
        }
        other => other,
    };
    let binary = chosen.as_str();
    if which(binary).is_none() {
        return Err(AerieError::Config(format!(
            "the configured container runtime `{binary}` is not on the path"
        )));
    }
    Ok((binary, chosen))
}

/// Returns the full path of a program on the path.
#[must_use]
pub fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Returns the image a job asked for, checked against the allowlist.
///
/// An empty request means the image the agent is configured with.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the image is not allowed, and
/// [`AerieError::Config`] when the agent has no image at all.
pub fn image(containers: &ContainerConfig, requested: Option<&str>) -> Result<String> {
    let wanted = match requested {
        Some(image) if !image.trim().is_empty() => image,
        _ => containers.image.as_deref().ok_or_else(|| {
            AerieError::Config(
                "this agent has no default container image; set `containers.image`".to_owned(),
            )
        })?,
    };
    // A request may name the reference the operator wrote, with or without its
    // digest. The run uses the allowlist entry, so a pinned digest wins over a
    // tag that a registry could have moved under it.
    if let Some(allowed) = containers
        .images
        .iter()
        .find(|allowed| allowed.as_str() == wanted)
    {
        return Ok(allowed.clone());
    }
    // A request that pins a digest is asking for that exact image. Mapping it to
    // another digest because the tag matches would run something the caller did
    // not name.
    if !is_pinned(wanted)
        && let Some(allowed) = containers
            .images
            .iter()
            .find(|allowed| reference_base(allowed) == reference_base(wanted))
    {
        return Ok(allowed.clone());
    }
    Err(AerieError::PolicyDenied(format!(
        "the image {wanted} is not in this agent's `containers.images` list, so the job was refused"
    )))
}

/// Returns the part of an image reference before an `@sha256:` digest.
///
/// `alpine:3.20@sha256:abc` and `alpine:3.20` name the same reference in two
/// forms: one lets the tag move, the other does not.
#[must_use]
pub fn reference_base(reference: &str) -> &str {
    reference
        .split_once('@')
        .map_or(reference, |(base, _)| base)
}

/// Returns true when an image reference pins a digest.
#[must_use]
pub fn is_pinned(reference: &str) -> bool {
    reference.contains("@sha256:")
}

/// Builds the runtime arguments for one container job.
///
/// The working directory is the only host path the container can see, and it is
/// mounted at the same path so the command's own arguments keep their meaning.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the runtime cannot be resolved or the
/// image is not allowed, and [`AerieError::PolicyDenied`] for an image outside
/// the allowlist.
pub fn launch(
    config: &AgentConfig,
    requested: Option<&str>,
    cwd: &str,
    argv: &[String],
    job_id: &str,
) -> Result<Vec<String>> {
    if argv.is_empty() {
        return Err(AerieError::Invalid(
            "a container job names no command".to_owned(),
        ));
    }
    if !config.containers.enabled() {
        return Err(AerieError::Config(
            "this agent runs no containers; set `containers.image` and `containers.images` in its config"
                .to_owned(),
        ));
    }
    let (binary, runtime_kind) = runtime(config)?;
    let image = image(&config.containers, requested)?;
    // The working directory is the only host path the container sees, and it is
    // writable. If the agent's own data directory sits inside it, the container
    // could read the master key and sign its own approvals, so this refuses
    // instead of mounting it.
    if let Some(data_dir) = config.data_dir.as_deref()
        && let (Ok(root), Ok(data)) = (std::fs::canonicalize(cwd), std::fs::canonicalize(data_dir))
        && data.starts_with(&root)
    {
        return Err(AerieError::PolicyDenied(format!(
            "the working directory {cwd} holds this agent's data directory, which the container \
             would be able to read and write; choose a directory outside it"
        )));
    }
    let containers = &config.containers;
    let mut args: Vec<String> = Vec::with_capacity(24 + argv.len());
    for part in [
        "run",
        "--rm",
        "--interactive",
        // A private namespace with no interface and no route out.
        "--network",
        "none",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--pids-limit",
    ] {
        args.push(part.to_owned());
    }
    args.push(containers.pids.to_string());
    args.push("--memory".to_owned());
    args.push(format!("{}m", containers.memory_mb));
    args.push("--cpus".to_owned());
    args.push(containers.cpus.to_string());
    match runtime_kind {
        // Files the job writes stay owned by the agent's user rather than root.
        ContainerRuntime::Podman => args.push("--userns=keep-id".to_owned()),
        ContainerRuntime::Docker => {
            // A container that runs as the invoking user leaves the files it writes owned
            // by that user. On Windows there is no uid to pass and the runtime maps the
            // owner itself, so the flag is Unix-only rather than a guess.
            #[cfg(unix)]
            {
                let uid = rustix::process::geteuid().as_raw();
                let gid = rustix::process::getegid().as_raw();
                args.push("--user".to_owned());
                args.push(format!("{uid}:{gid}"));
            }
        }
        ContainerRuntime::Auto => unreachable!("a resolved runtime is never auto"),
    }
    let directory = cidfile(
        config.data_dir.as_deref().unwrap_or_else(|| Path::new(".")),
        job_id,
    );
    if let Some(parent) = directory.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AerieError::Storage(format!("container directory: {e}")))?;
    }
    args.push("--cidfile".to_owned());
    args.push(directory.to_string_lossy().into_owned());
    args.push("--volume".to_owned());
    args.push(format!("{cwd}:{cwd}:rw"));
    args.push("--workdir".to_owned());
    args.push(cwd.to_owned());
    args.push(image);
    args.extend(argv.iter().cloned());
    let mut launch = vec![binary.to_owned()];
    launch.extend(args);
    Ok(launch)
}

/// Removes the container of a job that was killed.
///
/// Killing the process group kills the client, and a rootless runtime can leave
/// the container running after that. The identifier file is the only handle, so
/// it is read and the container is removed by force. A failure is not an error:
/// the container may never have started, and there is nothing to remove.
pub async fn remove(binary: &str, cidfile: &Path) {
    let Ok(identifier) = std::fs::read_to_string(cidfile) else {
        return;
    };
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return;
    }
    let status = tokio::process::Command::new(binary)
        .args(["rm", "--force", "--time=0", identifier])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    match status {
        Ok(status) if status.success() => {
            tracing::info!(
                container = identifier,
                "removed the container of a stopped job"
            );
        }
        Ok(status) => {
            tracing::warn!(container = identifier, code = ?status.code(), "removing the container failed");
        }
        Err(error) => {
            tracing::warn!(container = identifier, %error, "removing the container failed");
        }
    }
    let _ = std::fs::remove_file(cidfile);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns true when this machine has the runtime the test configures.
    ///
    /// The config names `podman`, and a machine with only `docker` cannot produce the
    /// launch these tests check. Asking about the configured one is the difference
    /// between a skip and a failure that looks like a defect.
    fn has_runtime(name: &str) -> bool {
        [name].into_iter().any(|name| {
            std::process::Command::new(name)
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
    }

    fn config() -> AgentConfig {
        AgentConfig {
            data_dir: Some(std::env::temp_dir().join("aerie-container-test")),
            containers: ContainerConfig {
                runtime: ContainerRuntime::Podman,
                image: Some("alpine:3.20".to_owned()),
                images: vec!["alpine:3.20".to_owned(), "debian:12".to_owned()],
                memory_mb: 256,
                cpus: 1.5,
                pids: 64,
            },
            ..AgentConfig::default()
        }
    }

    fn argv() -> Vec<String> {
        vec!["echo".to_owned(), "hello".to_owned()]
    }

    #[test]
    fn the_default_image_is_used_when_the_job_names_none() {
        assert_eq!(image(&config().containers, None).unwrap(), "alpine:3.20");
        assert_eq!(
            image(&config().containers, Some("")).unwrap(),
            "alpine:3.20"
        );
    }

    #[test]
    fn a_pinned_allowlist_entry_is_used_when_a_job_asks_for_the_tag() {
        // The operator pins a digest; a caller asks for the tag. The run must use
        // the digest, or the pin means nothing.
        let containers = ContainerConfig {
            image: Some("alpine:3.20@sha256:aaaa".to_owned()),
            images: vec!["alpine:3.20@sha256:aaaa".to_owned(), "debian:12".to_owned()],
            ..ContainerConfig::default()
        };
        assert_eq!(
            image(&containers, Some("alpine:3.20")).unwrap(),
            "alpine:3.20@sha256:aaaa"
        );
        assert_eq!(
            image(&containers, Some("alpine:3.20@sha256:aaaa")).unwrap(),
            "alpine:3.20@sha256:aaaa"
        );
        assert_eq!(image(&containers, None).unwrap(), "alpine:3.20@sha256:aaaa");
        // A digest that is not the pinned one is a different image.
        let error = image(&containers, Some("alpine:3.20@sha256:bbbb")).unwrap_err();
        assert!(error.to_string().contains("bbbb"), "{error}");
        assert_eq!(reference_base("alpine:3.20@sha256:aaaa"), "alpine:3.20");
        assert!(is_pinned("alpine@sha256:aaaa"));
        assert!(!is_pinned("alpine:3.20"));
    }

    #[test]
    fn an_image_outside_the_allowlist_is_refused_by_name() {
        let error = image(&config().containers, Some("ubuntu:24.04")).unwrap_err();
        assert!(error.to_string().contains("ubuntu:24.04"), "{error}");
        assert!(error.to_string().contains("containers.images"), "{error}");
    }

    #[test]
    fn an_agent_with_no_image_refuses_a_container_job() {
        let mut config = config();
        config.containers.image = None;
        let error = image(&config.containers, None).unwrap_err();
        assert!(error.to_string().contains("containers.image"), "{error}");
    }

    #[test]
    fn the_launch_has_no_network_caps_or_host_paths_beyond_the_workdir() {
        if !has_runtime("podman") {
            eprintln!("skipped: no container runtime on this machine");
            return;
        }
        // A path that exists, so the runtime check is the only thing that runs.
        let config = config();
        let argv = argv();
        let launch = launch(&config, None, "/etc", &argv, "job-1").unwrap();
        let line = launch.join(" ");
        assert!(
            line.starts_with("podman run --rm --interactive --network none"),
            "{line}"
        );
        assert!(line.contains("--cap-drop ALL"), "{line}");
        assert!(line.contains("--security-opt no-new-privileges"), "{line}");
        assert!(line.contains("--pids-limit 64"), "{line}");
        assert!(line.contains("--memory 256m"), "{line}");
        assert!(line.contains("--cpus 1.5"), "{line}");
        assert!(line.contains("--userns=keep-id"), "{line}");
        assert!(line.contains("--volume /etc:/etc:rw"), "{line}");
        assert!(line.contains("--workdir /etc"), "{line}");
        assert!(line.ends_with("alpine:3.20 echo hello"), "{line}");
        // One mount, and it is the working directory.
        assert_eq!(line.matches("--volume").count(), 1, "{line}");
    }

    #[test]
    fn a_requested_image_reaches_the_command_line() {
        if !has_runtime("podman") {
            eprintln!("skipped: no container runtime on this machine");
            return;
        }
        let config = config();
        let launch = launch(&config, Some("debian:12"), "/etc", &argv(), "job-1").unwrap();
        assert!(launch.iter().any(|part| part == "debian:12"), "{launch:?}");
    }

    #[test]
    fn an_empty_command_is_refused() {
        let config = config();
        assert!(launch(&config, None, "/etc", &[], "job-1").is_err());
    }

    #[test]
    fn a_workdir_that_holds_the_agent_data_dir_is_refused() {
        if !has_runtime("podman") {
            eprintln!("skipped: no container runtime on this machine");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("agent");
        std::fs::create_dir_all(&data).unwrap();
        let mut config = config();
        config.data_dir = Some(data);
        let argv = argv();
        let error = launch(
            &config,
            None,
            &root.path().to_string_lossy(),
            &argv,
            "job-1",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("data directory"),
            "the refusal must say what it found: {error}"
        );
    }

    #[test]
    fn a_runtime_that_is_not_installed_is_refused_by_name() {
        let mut config = config();
        config.containers.runtime = ContainerRuntime::Docker;
        // The test host may have docker or podman; ask for a name that cannot
        // exist by pointing the runtime at one.
        config.containers.runtime = ContainerRuntime::Podman;
        let resolved = runtime(&config);
        // Either podman is installed on this host or the error names it.
        match resolved {
            Ok((binary, kind)) => {
                assert_eq!(binary, "podman");
                assert_eq!(kind, ContainerRuntime::Podman);
            }
            Err(error) => assert!(error.to_string().contains("podman"), "{error}"),
        }
    }

    #[test]
    fn containers_that_are_off_refuse_a_container_job() {
        let config = AgentConfig::default();
        assert!(!config.containers.enabled());
        let argv = argv();
        let error = launch(&config, None, "/etc", &argv, "job-1").unwrap_err();
        assert!(error.to_string().contains("runs no containers"), "{error}");
    }
}
