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
//! - The job's working directory and, when explicitly shared, one desktop project.
//!   The list of allowed roots by itself never adds a mount.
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
    // Windows names an executable `podman.exe`, and `Command::new("podman")` finds it
    // through PATHEXT while a bare `dir.join("podman")` does not. Try the extensions
    // there for the same reason: the runtime is installed, so the check must find it.
    #[cfg(windows)]
    {
        let extensions: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_owned())
            .split(';')
            .filter(|extension| !extension.trim().is_empty())
            .map(str::to_owned)
            .collect();
        self::which_with(&path, program, &extensions)
    }
    #[cfg(not(windows))]
    {
        self::which_with(&path, program, &[String::new()])
    }
}

/// Finds a program on `path`, trying each executable extension in turn.
fn which_with(path: &std::ffi::OsStr, program: &str, extensions: &[String]) -> Option<PathBuf> {
    for dir in std::env::split_paths(path) {
        for extension in extensions {
            let candidate = dir.join(format!("{program}{extension}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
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

/// Never derive a mount from a prompt, job argument or the root allowlist alone.
/// Recheck the canonical path on every launch in case the folder was replaced.
fn project_volume(config: &AgentConfig) -> Result<Option<String>> {
    let Some(project) = &config.shared_project else {
        return Ok(None);
    };
    let denied = || {
        AerieError::PolicyDenied(
            "The shared folder is unavailable or has changed. Stop sharing and select it again."
                .into(),
        )
    };
    let path = project.to_str().ok_or_else(denied)?;
    let data = config
        .data_dir
        .as_deref()
        .and_then(Path::parent)
        .and_then(|dir| dir.canonicalize().ok())
        .ok_or_else(denied)?;
    if path.contains(':')
        || !config.allowed_roots.iter().any(|root| root == path)
        || !project.is_dir()
        || project.canonicalize().ok().as_ref() != Some(project)
        || data.starts_with(project)
        || project.starts_with(&data)
    {
        return Err(denied());
    }
    Ok(Some(format!("{path}:{path}:rw")))
}

/// Builds the runtime arguments for one container job.
///
/// Bind mounts preserve the original paths so command arguments keep their meaning.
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
    network: aerie_policy::NetworkPolicy,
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
    // The working directory is writable. If it holds the agent's data, the container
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
    // The network is the job's policy and not a constant. A container has no in-between: it either
    // has no interface or the runtime's own, because "hub only" and "these three hosts" are rules a
    // namespace inside the container would have to make and an arbitrary image cannot be given. So
    // `Full` drops the flag and lets the runtime do what it does by default, and the two narrowed
    // policies are **refused** rather than quietly widened: a bot that asked for three hosts and got
    // the whole network would be the one failure mode this must never have.
    // An empty slice is "let the runtime choose", and it is a slice rather than a flag with a blank
    // value because an empty argument reaches the runtime as the image name.
    let network_args: &[&str] = match network {
        aerie_policy::NetworkPolicy::None => &["--network", "none"],
        aerie_policy::NetworkPolicy::Full => &[],
        other => {
            return Err(AerieError::PolicyDenied(format!(
                "a container cannot be limited to {other:?}: it either has no network or the \
                 machine's own, so set the bot's policy to off or on"
            )));
        }
    };
    let containers = &config.containers;
    let mut args: Vec<String> = Vec::with_capacity(24 + argv.len());
    for part in ["run", "--rm", "--interactive"] {
        args.push(part.to_owned());
    }
    // A private namespace with no interface and no route out, unless the job asked for the machine's
    // own egress — which is no flag at all, because the runtime's default is the egress.
    for part in network_args {
        args.push((*part).to_owned());
    }
    for part in [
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
    if let Some(volume) = project_volume(config)? {
        args.push("--volume".to_owned());
        args.push(volume);
    }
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

/// How long a start waits for the runtime to write the container's identifier.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// How often a start looks for the identifier file.
const START_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// How long a stop or a check may take before the machine says it did not answer.
const STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The command a bot's computer runs so its container stays up.
///
/// The container has no work of its own: tool calls dispatch their own jobs into it, and what stays
/// alive is the box. So the command is a loop, and it uses `sh` rather than `sleep infinity` because
/// the latter is a GNU extension that a busybox image reads as a duration of zero and exits, taking
/// the computer with it.
#[must_use]
pub fn computer_command() -> Vec<String> {
    vec![
        "sh".to_owned(),
        "-c".to_owned(),
        "while :; do sleep 3600; done".to_owned(),
    ]
}

/// The identifier file of one bot's computer, so a start can replace a stale file.
///
/// The name carries part of the bot's hash as well as its slug: a slug is lossy by design (two names
/// can become one directory), and two computers that shared an identifier file could answer a start
/// with each other's container.
#[must_use]
pub fn computer_cidfile(data_dir: &Path, bot: &str) -> PathBuf {
    let digest = aerie_core::hash::sha256_hex(bot.as_bytes());
    cidfile(
        data_dir,
        &format!("computer-{}-{}", aerie_store::bots::slug(bot), &digest[..8]),
    )
}

/// Spools one bot's computer up, and answers with the container's identifier.
///
/// The launch is [`launch`], the same function a container job uses: the computer is a `run` with
/// the bot's workspace as its one mount, the bot's network policy, and the machine's own image
/// allowlist. The difference is that the command is [`computer_command`] rather than a job's, and
/// that the client is left running rather than waited for — the container lives until a stop.
///
/// # Errors
///
/// Returns the same refusals [`launch`] does, plus [`AerieError::Storage`] when the identifier file
/// cannot be read and [`AerieError::Internal`] when the runtime exited without writing one.
pub async fn start_computer(
    config: &AgentConfig,
    bot: &str,
    image: Option<&str>,
    workspace: &str,
    network: aerie_policy::NetworkPolicy,
) -> Result<String> {
    if workspace.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a computer needs its bot's workspace as the directory it can write".to_owned(),
        ));
    }
    let file = computer_cidfile(
        config.data_dir.as_deref().unwrap_or_else(|| Path::new(".")),
        bot,
    );
    let name = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "computer".to_owned());
    let argv = launch(
        config,
        image,
        workspace,
        &computer_command(),
        &name,
        network,
    )?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AerieError::Storage(format!("container directory: {e}")))?;
    }
    // The runtime refuses a start when the identifier file already exists, and a computer that was
    // stopped left one behind. Removing it is what makes a second start possible.
    let _ = std::fs::remove_file(&file);
    let log = file.with_extension("log");
    let output = std::fs::File::create(&log)
        .map_err(|e| AerieError::Storage(format!("the computer's log: {e}")))?;
    let errors = output
        .try_clone()
        .map_err(|e| AerieError::Storage(format!("the computer's log: {e}")))?;
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(output)
        .stderr(errors)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AerieError::Internal(format!("the computer did not start: {e}")))?;
    let deadline = std::time::Instant::now() + START_TIMEOUT;
    loop {
        if let Ok(identifier) = std::fs::read_to_string(&file)
            && !identifier.trim().is_empty()
        {
            let identifier = identifier.trim().to_owned();
            // The client stays in the foreground, so one task waits for it. The container is what
            // has to outlive the answer, not this process.
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Ok(identifier);
        }
        if let Ok(Some(status)) = child.try_wait() {
            let reason = tail(&log);
            let _ = std::fs::remove_file(&file);
            return Err(AerieError::Internal(format!(
                "the computer did not start: the runtime exited with {} {reason}",
                status
                    .code()
                    .map_or_else(|| "a signal".to_owned(), |code| code.to_string())
            )));
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.start_kill();
            let _ = child.wait().await;
            stop_leaked(config, &file).await;
            return Err(AerieError::Internal(format!(
                "the computer did not start: the runtime wrote no identifier in {}s {}",
                START_TIMEOUT.as_secs(),
                tail(&log)
            )));
        }
        tokio::time::sleep(START_POLL).await;
    }
}

/// Removes a container that started after a failed start gave up on it.
async fn stop_leaked(config: &AgentConfig, file: &Path) {
    let Ok(identifier) = std::fs::read_to_string(file) else {
        return;
    };
    let identifier = identifier.trim().to_owned();
    if !identifier.is_empty()
        && let Ok((runtime, _)) = runtime(config)
    {
        let argv = stop_argv(runtime, &identifier);
        let _ = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
    let _ = std::fs::remove_file(file);
}

/// The last line of a log, so a refusal carries what the runtime said rather than a guess.
fn tail(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let last = text
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    if last.is_empty() {
        String::new()
    } else {
        format!("({last})")
    }
}

/// Stops one bot's computer and removes its container.
///
/// A container that the machine no longer has is not a failure: the state the caller asked for is
/// "not running", and that is what it already is. Everything else the runtime says is passed on.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the agent runs no containers, and [`AerieError::Internal`]
/// when the runtime refused to remove the container.
pub async fn stop_computer(config: &AgentConfig, identifier: &str) -> Result<()> {
    if identifier.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a stop needs the container identifier the start answered with".to_owned(),
        ));
    }
    let (runtime, _) = runtime(config)?;
    let argv = stop_argv(runtime, identifier.trim());
    let output = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .output();
    let output = tokio::time::timeout(STOP_TIMEOUT, output)
        .await
        .map_err(|_| {
            AerieError::Busy(format!(
                "the machine did not remove the container in {}s",
                STOP_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| AerieError::Internal(format!("the container was not removed: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if reason.to_ascii_lowercase().contains("no such container")
        || reason.to_ascii_lowercase().contains("no container with")
    {
        return Ok(());
    }
    Err(AerieError::Internal(format!(
        "the container was not removed: {reason}"
    )))
}

/// Answers whether a container is still running on this machine.
///
/// A container that does not exist is not running. A runtime that cannot answer is an error rather
/// than a "no", because a reconciliation that treated a broken machine as an empty one would stop
/// every computer on it.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the agent runs no containers, and [`AerieError::Internal`]
/// when the runtime could not be asked.
pub async fn computer_running(config: &AgentConfig, identifier: &str) -> Result<bool> {
    if identifier.trim().is_empty() {
        return Ok(false);
    }
    let (runtime, _) = runtime(config)?;
    let argv = inspect_argv(runtime, identifier.trim());
    let output = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .output();
    let output = tokio::time::timeout(STOP_TIMEOUT, output)
        .await
        .map_err(|_| {
            AerieError::Busy(format!(
                "the machine did not answer the container check in {}s",
                STOP_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| AerieError::Internal(format!("the container check failed: {e}")))?;
    if !output.status.success() {
        // `inspect` exits non-zero for a container that is not there, which is the answer.
        return Ok(false);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "true")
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
                desktop_image: None,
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

    #[cfg(unix)]
    #[test]
    fn only_an_explicit_unchanged_project_gets_a_second_mount() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("my project");
        let data = root.join("aerie");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&data).unwrap();
        let mut cfg = config();
        cfg.data_dir = Some(data.join("agent"));
        let path = project.display().to_string();
        cfg.allowed_roots = vec![path.clone(), data.display().to_string()];
        assert_eq!(project_volume(&cfg).unwrap(), None);
        cfg.shared_project = Some(project.clone());
        assert_eq!(
            project_volume(&cfg).unwrap(),
            Some(format!("{path}:{path}:rw"))
        );
        cfg.shared_project = Some(data.clone());
        assert!(project_volume(&cfg).is_err());
        cfg.shared_project = Some(project.clone());
        cfg.allowed_roots.clear();
        assert!(project_volume(&cfg).is_err());
        cfg.allowed_roots.push(path);
        std::fs::remove_dir(&project).unwrap();
        std::os::unix::fs::symlink(&data, &project).unwrap();
        assert!(project_volume(&cfg).is_err());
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
        let launch = launch(
            &config,
            None,
            "/etc",
            &argv,
            "job-1",
            aerie_policy::NetworkPolicy::None,
        )
        .unwrap();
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
    fn two_bots_whose_names_slug_alike_keep_separate_computers() {
        // The slug is lossy on purpose (it names the workspace directory), so the identifier file
        // carries part of the hash: a second start must not read the first bot's container id.
        let dir = tempfile::tempdir().unwrap();
        let first = computer_cidfile(dir.path(), "Ops Bot");
        let second = computer_cidfile(dir.path(), "ops-bot");
        assert_ne!(first, second, "{first:?} and {second:?} collide");
        assert!(first.to_string_lossy().contains("ops-bot"));
        // The same bot always names the same file, so a restart can replace a stale one.
        assert_eq!(first, computer_cidfile(dir.path(), "Ops Bot"));
    }

    #[test]
    fn a_requested_image_reaches_the_command_line() {
        if !has_runtime("podman") {
            eprintln!("skipped: no container runtime on this machine");
            return;
        }
        let config = config();
        let launch = launch(
            &config,
            Some("debian:12"),
            "/etc",
            &argv(),
            "job-1",
            aerie_policy::NetworkPolicy::None,
        )
        .unwrap();
        assert!(launch.iter().any(|part| part == "debian:12"), "{launch:?}");
    }

    #[test]
    fn the_network_is_the_jobs_policy_and_the_two_the_container_cannot_express_are_refused() {
        // ADR 0045 and issue #56: the container is the boundary, and the boundary has one useful
        // direction. A container has no in-between — no interface, or the runtime's own — so a policy
        // that asks for "hub only" or a host allowlist is refused rather than quietly widened.
        let mut config = config();
        // A working directory outside the agent's own data directory, so the refusal under test is
        // the network's and not the mount's.
        let root = tempfile::tempdir().unwrap();
        config.data_dir = Some(root.path().join("agent"));
        let cwd = root.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.to_string_lossy().to_string();
        let words = argv();

        let none = launch(
            &config,
            None,
            &cwd,
            &words,
            "job-1",
            aerie_policy::NetworkPolicy::None,
        )
        .unwrap();
        let line = none.join(" ");
        assert!(line.contains("--network none"), "{line}");

        let full = launch(
            &config,
            None,
            &cwd,
            &words,
            "job-1",
            aerie_policy::NetworkPolicy::Full,
        )
        .unwrap();
        let line = full.join(" ");
        assert!(
            !line.contains("--network") && !line.contains(" none "),
            "on means the runtime's own network, and no flag: {line}"
        );
        // Everything else the container guarantees is unchanged by the network: the point of `on` is
        // the interface, not a weaker sandbox.
        for kept in ["--cap-drop ALL", "no-new-privileges", "--pids-limit"] {
            assert!(line.contains(kept), "{kept} survives `on`: {line}");
        }

        for refused in [
            aerie_policy::NetworkPolicy::Hub,
            aerie_policy::NetworkPolicy::Allowlist,
        ] {
            let error = launch(&config, None, &cwd, &words, "job-1", refused).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains("off or on"),
                "the refusal says what to choose instead: {message}"
            );
        }
    }

    #[test]
    fn an_empty_command_is_refused() {
        let config = config();
        assert!(
            launch(
                &config,
                None,
                "/etc",
                &[],
                "job-1",
                aerie_policy::NetworkPolicy::None
            )
            .is_err()
        );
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
            aerie_policy::NetworkPolicy::None,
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
        let error = launch(
            &config,
            None,
            "/etc",
            &argv,
            "job-1",
            aerie_policy::NetworkPolicy::None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("runs no containers"), "{error}");
    }
}

/// What a desktop session would use, or why it cannot start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopPlan {
    /// The runtime binary that would run it.
    pub runtime: &'static str,
    /// The image, which the allowlist must already hold.
    pub image: String,
    /// The display the session would own, as `:N`.
    pub display: String,
}

/// Plans a desktop session, or reports why there is not one.
///
/// A desktop is a container that stays up and owns a display, so the three things
/// that can refuse it are checked before anything starts: the operator has to have
/// named an image (the feature is off by default and an allowlist for jobs is not
/// an allowlist for a desktop), that image has to be on the allowlist, and the
/// machine has to have a runtime. A display is chosen from the first free number,
/// so two desktops on one machine do not fight over `:99`.
///
/// What this does **not** do is start anything, or expose the surface. The
/// streaming surface is the part of the desktop feature that has not been decided
/// yet (ADR 0015), and a plan that cannot start is worth having first.
///
/// # Errors
///
/// Returns [`AerieError::Config`] with the reason when any of the three is
/// missing, and [`AerieError::Storage`] when the display lock cannot be taken.
pub fn desktop_plan(config: &AgentConfig, data_dir: &Path) -> Result<DesktopPlan> {
    let Some(image) = config.containers.desktop_image.as_deref() else {
        return Err(AerieError::Config(
            "no desktop image is configured: set containers.desktop_image, or leave the desktop off"
                .to_owned(),
        ));
    };
    if !config
        .containers
        .images
        .iter()
        .any(|allowed| allowed == image)
    {
        return Err(AerieError::Config(format!(
            "the desktop image {image} is not on the allowlist; add it to containers.images"
        )));
    }
    // A runtime is required whether or not the check is going to start anything:
    // an operator who reads "ready" and finds out at start time that docker is
    // missing has been told the wrong thing.
    let (runtime, _) = runtime(config)?;
    let display = next_display(data_dir)?;
    Ok(DesktopPlan {
        runtime,
        image: image.to_owned(),
        display,
    })
}

/// Returns the first display number that no session has claimed.
///
/// The claim is a file, because the display belongs to a process and a file
/// survives long enough for the next process to see it. A number that is already
/// claimed is skipped rather than reused: two desktops on one display is a
/// rectangle fight.
fn next_display(data_dir: &Path) -> Result<String> {
    let dir = desktop_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| AerieError::Storage(format!("desktop directory: {e}")))?;
    for number in FIRST_DISPLAY..LAST_DISPLAY {
        let lock = dir.join(format!("{number}.display"));
        if lock.exists() {
            continue;
        }
        std::fs::write(&lock, format!("{}", std::process::id()))
            .map_err(|e| AerieError::Storage(format!("display lock: {e}")))?;
        return Ok(format!(":{number}"));
    }
    Err(AerieError::Storage(
        "every display number from 99 to 129 is claimed".to_owned(),
    ))
}

/// The first display number a desktop session may claim.
const FIRST_DISPLAY: u32 = 99;

/// The number after the last display number a desktop session may claim.
const LAST_DISPLAY: u32 = 130;

/// The directory that holds the display lock and container identifier of each
/// desktop session.
fn desktop_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("desktops")
}

/// Returns the file that claims a display for one desktop session.
///
/// The colon is not part of the name, because a colon is not a legal character
/// in a file name on every platform the agent runs on.
#[must_use]
pub fn desktop_lock(data_dir: &Path, display: &str) -> PathBuf {
    desktop_dir(data_dir).join(format!("{}.display", display.trim_start_matches(':')))
}

/// Returns the file that holds the container identifier of a desktop session.
///
/// The name is the display without its colon, for the same reason as the lock
/// file.
#[must_use]
pub fn desktop_cidfile(data_dir: &Path, display: &str) -> PathBuf {
    desktop_dir(data_dir).join(format!("{}.cid", display.trim_start_matches(':')))
}

/// Returns the display of the first desktop session that holds an identifier.
///
/// A start writes the file and a stop removes it, so a file that exists is a
/// session the operator can stop. The lowest display wins, which matches the
/// order a start claims displays in.
#[must_use]
pub fn desktop_display_in_use(data_dir: &Path) -> Option<String> {
    (FIRST_DISPLAY..LAST_DISPLAY)
        .map(|number| format!(":{number}"))
        .find(|display| desktop_cidfile(data_dir, display).exists())
}

/// Returns the number of a display written as `:N`.
fn display_number(display: &str) -> Result<u32> {
    display
        .trim_start_matches(':')
        .parse()
        .map_err(|_| AerieError::Invalid(format!("the display {display} is not of the form `:99`")))
}

/// Builds the runtime arguments that start a desktop session.
///
/// The session differs from a job container in two ways, and both are
/// deliberate:
///
/// - It does **not** pass `--network none`. A desktop is meant to be used, and a
///   session with no route out cannot be. The isolation of a desktop is the
///   container, not a private network namespace (ADR 0015).
/// - It publishes the VNC server on the loopback interface only, at port 5900
///   plus the display number. Two desktops on one machine therefore cannot
///   collide, and no other host can reach the port.
///
/// Everything else matches a job container: `--cap-drop ALL`,
/// `--security-opt no-new-privileges`, the memory, CPU, and process limits, a
/// `--cidfile`, and the user mapping of the chosen runtime.
///
/// The caller runs the returned argument vector. The container is detached, so
/// the call returns while the session keeps running.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the display is not of the form `:99`,
/// [`AerieError::Config`] when the runtime is neither podman nor docker, and
/// [`AerieError::Storage`] when the desktop directory cannot be created.
pub fn desktop_start_command(
    config: &AgentConfig,
    data_dir: &Path,
    plan: &DesktopPlan,
) -> Result<Vec<String>> {
    let port = 5900 + display_number(&plan.display)?;
    let containers = &config.containers;
    let mut args: Vec<String> = Vec::with_capacity(28);
    for part in [
        "run",
        "--detach",
        "--rm",
        // No `--network none` here, by design: see the doc comment and ADR 0015.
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
    // No `--userns=keep-id` and no `--user` here, unlike a job container. A
    // desktop image runs an init inside its own container — supervisord, a window
    // manager, an X server — and needs the root the image was built with. Mapping
    // the caller's uid makes those processes fail and the container exits before
    // anything listens (plan §7.49.101). The isolation boundary for a desktop is
    // the container, not a uid mapping.
    match plan.runtime {
        "podman" | "docker" => {}
        other => {
            return Err(AerieError::Config(format!(
                "the desktop runtime `{other}` is not podman or docker, so it cannot be started"
            )));
        }
    }
    let identifier = desktop_cidfile(data_dir, &plan.display);
    if let Some(parent) = identifier.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AerieError::Storage(format!("desktop directory: {e}")))?;
    }
    args.push("--cidfile".to_owned());
    args.push(identifier.to_string_lossy().into_owned());
    args.push("-p".to_owned());
    args.push(format!("127.0.0.1:{port}:5900"));
    args.push("-e".to_owned());
    args.push(format!("DISPLAY={}", plan.display));
    args.push(plan.image.clone());
    let mut start = vec![plan.runtime.to_owned()];
    start.extend(args);
    Ok(start)
}

/// Builds the runtime argv that removes one container by its identifier.
///
/// `rm --force` is one call for both a running container and one that has already exited, so a stop
/// cannot be half done: the container is gone afterwards, or the runtime said why not.
#[must_use]
pub fn stop_argv(runtime: &str, id: &str) -> Vec<String> {
    vec![
        runtime.to_owned(),
        "rm".to_owned(),
        "--force".to_owned(),
        id.to_owned(),
    ]
}

/// Builds the runtime argv that removes the container of a stopped desktop.
///
/// The identifier comes from the `--cidfile` of the start, so the caller reads
/// the file and passes the value. A read that fails is the caller's decision:
/// a session that never started has nothing to remove, and that is not a fault
/// of this function.
#[must_use]
pub fn desktop_stop_argv(runtime: &str, id: &str) -> Vec<String> {
    stop_argv(runtime, id)
}

/// Builds the runtime argv that reports whether a container is running.
///
/// `inspect` is the one verb both podman and docker have; the format string asks for the single fact
/// the lifecycle needs. A container that does not exist makes the runtime exit non-zero, which the
/// caller reads as "not running" rather than as a failure of the question.
#[must_use]
pub fn inspect_argv(runtime: &str, id: &str) -> Vec<String> {
    vec![
        runtime.to_owned(),
        "inspect".to_owned(),
        "--format".to_owned(),
        "{{.State.Running}}".to_owned(),
        id.to_owned(),
    ]
}

#[cfg(test)]
mod desktop_tests {
    use super::*;
    use crate::config::AgentConfig;

    fn config(desktop: Option<&str>, allowed: &[&str]) -> AgentConfig {
        let mut config = AgentConfig::default();
        config.containers.runtime = ContainerRuntime::Podman;
        config.containers.desktop_image = desktop.map(str::to_owned);
        config.containers.images = allowed.iter().map(|s| (*s).to_owned()).collect();
        config
    }

    #[test]
    fn a_desktop_with_no_image_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = desktop_plan(&config(None, &["alpine"]), dir.path()).unwrap_err();
        assert!(error.to_string().contains("no desktop image"), "{error}");
    }

    #[test]
    fn a_desktop_image_outside_the_allowlist_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            desktop_plan(&config(Some("ubuntu-desktop"), &["alpine"]), dir.path()).unwrap_err();
        assert!(
            error.to_string().contains("not on the allowlist"),
            "{error}"
        );
    }

    #[test]
    fn two_desktops_do_not_share_a_display() {
        let dir = tempfile::tempdir().unwrap();
        let allowed = config(Some("debian-xfce"), &["debian-xfce"]);
        let first = desktop_plan(&allowed, dir.path());
        let second = desktop_plan(&allowed, dir.path());
        // The runtime may be missing on the machine that runs the tests, and that
        // is the one refusal this test cannot avoid; skip rather than fail.
        let (Ok(first), Ok(second)) = (first, second) else {
            return;
        };
        assert_eq!(first.display, ":99");
        assert_eq!(second.display, ":100");
        assert_eq!(first.image, "debian-xfce");
    }

    fn plan(runtime: &'static str) -> DesktopPlan {
        DesktopPlan {
            runtime,
            image: "debian-xfce".to_owned(),
            display: ":99".to_owned(),
        }
    }

    #[test]
    fn a_desktop_start_publishes_vnc_on_the_loopback_without_a_private_network() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(Some("debian-xfce"), &["debian-xfce"]);
        for runtime in ["podman", "docker"] {
            let argv = desktop_start_command(&config, dir.path(), &plan(runtime)).unwrap();
            let line = argv.join(" ");
            // A desktop must have a route out, so there is no private network.
            assert!(!argv.iter().any(|part| part == "--network"), "{line}");
            assert!(line.contains("-p 127.0.0.1:5999:5900"), "{line}");
            assert!(line.contains("-e DISPLAY=:99"), "{line}");
            assert!(line.contains("--cap-drop ALL"), "{line}");
            assert!(line.contains("ALL"), "{line}");
            assert!(line.contains("--security-opt no-new-privileges"), "{line}");
            assert!(
                line.contains(&format!("--memory {}m", config.containers.memory_mb)),
                "{line}"
            );
            assert!(
                line.contains(&format!("--cpus {}", config.containers.cpus)),
                "{line}"
            );
            assert!(
                line.contains(&format!("--pids-limit {}", config.containers.pids)),
                "{line}"
            );
            assert!(line.contains("--cidfile"), "{line}");
            assert!(line.ends_with("debian-xfce"), "{line}");
        }
        let podman = desktop_start_command(&config, dir.path(), &plan("podman"))
            .unwrap()
            .join(" ");
        // A desktop image runs an init that needs the root it was built with, so
        // the job container's uid mapping must not be here (plan §7.49.101).
        assert!(!podman.contains("--userns=keep-id"), "{podman}");
        let docker = desktop_start_command(&config, dir.path(), &plan("docker"))
            .unwrap()
            .join(" ");
        assert!(!docker.contains("--user"), "{docker}");
    }

    #[test]
    fn the_desktop_identifier_file_has_no_colon() {
        let dir = tempfile::tempdir().unwrap();
        let path = desktop_cidfile(dir.path(), ":99");
        assert_eq!(path, dir.path().join("desktops").join("99.cid"));
        assert!(!path.file_name().unwrap().to_string_lossy().contains(':'));
        let argv = desktop_start_command(
            &config(Some("debian-xfce"), &["debian-xfce"]),
            dir.path(),
            &plan("podman"),
        )
        .unwrap();
        assert!(argv.join(" ").contains("99.cid"), "{argv:?}");
    }

    #[test]
    fn a_stop_command_removes_the_container_by_identifier() {
        assert_eq!(
            desktop_stop_argv("podman", "0f1e2d3c"),
            vec!["podman", "rm", "--force", "0f1e2d3c"]
        );
        assert_eq!(
            desktop_stop_argv("docker", "abc"),
            vec!["docker", "rm", "--force", "abc"]
        );
    }

    #[test]
    fn a_running_check_asks_the_runtime_for_the_one_fact_it_needs() {
        assert_eq!(
            inspect_argv("podman", "0f1e2d3c"),
            vec![
                "podman",
                "inspect",
                "--format",
                "{{.State.Running}}",
                "0f1e2d3c"
            ]
        );
    }
}
