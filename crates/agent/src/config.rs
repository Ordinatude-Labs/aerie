//! The agent config.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};

use crate::egress::EgressMode;

// `main.rs` registers the modules, and it is owned by another change. The
// path attribute keeps this module at `src/sandbox.rs` until `main.rs` gets

/// How much the agent trusts the host's other users.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentMode {
    /// The agent runs as the invoking user, with policy and approvals.
    #[default]
    Standard,
    /// The agent runs as a dedicated unprivileged user with explicit roots, no
    /// job network, and a private data directory.
    Hardened,
}

impl AgentMode {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Hardened => "hardened",
        }
    }
}

/// The client surfaces that the agent offers.
///
/// Both are off by default. A terminal can run commands and a file browser
/// can read the host, so an operator opts in per machine.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClientsConfig {
    /// Offer an interactive terminal.
    #[serde(default)]
    pub pty: bool,
    /// Offer a file browser.
    #[serde(default)]
    pub files: bool,
    /// Allow the clipboard to be read and written.
    #[serde(default)]
    pub clipboard: bool,
    /// Allow input injection, which drives whatever has the focus.
    #[serde(default)]
    pub input: bool,
    /// Allow a recording from this machine's audio input.
    #[serde(default)]
    pub audio: bool,
    /// Allow a screen recording.
    #[serde(default)]
    pub video: bool,
}

/// Paths that a hardened agent refuses as a job root, because a root there is
/// the whole machine.
const FORBIDDEN_ROOTS: [&str; 3] = ["/", "/root", "/home"];

// Official multi-architecture Alpine 3.20.10 index. The runtime resolves it only
// when launching a job. No startup pull, mutable tags or extra host mounts.
const DESKTOP_JOB_IMAGE: &str = "docker.io/library/alpine@sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc";

/// The agent config file.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// The machine identifier after enrolment.
    pub machine_id: Option<String>,
    /// The hub URL. It must be `wss://` or loopback.
    pub hub_url: Option<String>,
    /// The data directory.
    pub data_dir: Option<PathBuf>,
    /// The PEM file that holds the certificate authority for the hub.
    ///
    /// When set, the agent trusts only the certificates in this file for this
    /// hub. It does not use the public roots and never adds to them.
    pub hub_ca: Option<PathBuf>,
    /// The roots where a job may read and write.
    #[serde(default)]
    pub allowed_roots: Vec<String>,
    /// One project explicitly shared with jobs for this desktop session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_project: Option<PathBuf>,
    /// How a job is isolated from the network. The default is a namespace.
    #[serde(default)]
    pub egress: EgressMode,
    /// The mode that the installer chose. Hardened refuses the settings that a
    /// dedicated service user does not need.
    #[serde(default)]
    pub mode: AgentMode,
    /// The client surfaces. Both are off unless the operator opts in.
    #[serde(default)]
    pub clients: ClientsConfig,
    /// The egress destinations that an `allowlist` job may reach.
    ///
    /// The default is empty, and `wrap_policy` then refuses an `allowlist` job.
    #[serde(default)]
    pub network_allowlist: crate::nft::Allowlist,
    /// The sandbox rules for a job.
    #[serde(default)]
    pub sandbox: crate::sandbox::Rules,
    /// The persistence files that this machine protects.
    #[serde(default)]
    pub persist: PersistConfig,
    /// The container runtime and the images this machine will run.
    #[serde(default)]
    pub containers: ContainerConfig,
}

/// Which container runtime to use.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerRuntime {
    /// Prefer `podman`, then `docker`. A rootless runtime needs no daemon and no
    /// `docker` group, which is why it is preferred.
    #[default]
    Auto,
    /// Rootless `podman`.
    Podman,
    /// `docker`, rootful or rootless.
    Docker,
}

impl ContainerRuntime {
    /// Returns the binary name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Podman => "podman",
            Self::Docker => "docker",
        }
    }
}

/// The container settings.
///
/// Containers are off until the operator names an image. Two lists of images are
/// in play: `images` is the allowlist, and `image` is the default that a job gets
/// when it asks for a container and names no image. A default that is not in the
/// allowlist is a configuration error, because it would refuse every job that
/// asked for it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerConfig {
    /// Which runtime to use.
    #[serde(default)]
    pub runtime: ContainerRuntime,
    /// The image a container job gets when it names none.
    #[serde(default)]
    pub image: Option<String>,
    /// The images this machine will run. A job that names another is refused.
    #[serde(default)]
    pub images: Vec<String>,
    /// The memory limit in mebibytes.
    #[serde(default = "default_memory_mb")]
    pub memory_mb: u32,
    /// The CPU limit, as a fraction of one core.
    #[serde(default = "default_cpus")]
    pub cpus: f64,
    /// The process limit inside the container.
    #[serde(default = "default_pids")]
    pub pids: u32,
    /// The image a desktop session runs in, when the operator allows one.
    ///
    /// A desktop is a container that stays up, so it is a separate decision from
    /// a job container: an operator who allows `alpine` for a job has not thereby
    /// allowed a full desktop to be started on the machine. Unset means no
    /// desktop, and the check refuses with that reason.
    #[serde(default)]
    pub desktop_image: Option<String>,
}

// The default is written out rather than derived, because a derive would give
// zero to every number and the validation would refuse the file that the
// documentation tells an operator to write.
impl Default for ContainerConfig {
    fn default() -> Self {
        Self {
            runtime: ContainerRuntime::default(),
            image: None,
            images: Vec::new(),
            desktop_image: None,
            memory_mb: default_memory_mb(),
            cpus: default_cpus(),
            pids: default_pids(),
        }
    }
}

/// The default memory limit: half a gibibyte.
fn default_memory_mb() -> u32 {
    512
}

/// The default CPU limit: one core.
fn default_cpus() -> f64 {
    1.0
}

/// The default process limit.
fn default_pids() -> u32 {
    128
}

impl ContainerConfig {
    /// Returns true when this machine runs containers at all.
    #[must_use]
    pub fn enabled(&self) -> bool {
        !self.images.is_empty() && self.image.is_some()
    }

    /// Checks the values that cannot work.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for a limit outside its range, a default
    /// image that the allowlist does not name, or a list with an empty entry.
    pub fn validate(&self) -> Result<()> {
        if self.memory_mb < 16 {
            return Err(AerieError::Config(format!(
                "containers.memory_mb is {}; the smallest usable limit is 16",
                self.memory_mb
            )));
        }
        if !(self.cpus.is_finite() && self.cpus > 0.0 && self.cpus <= 256.0) {
            return Err(AerieError::Config(format!(
                "containers.cpus is {}; name a limit above zero",
                self.cpus
            )));
        }
        if self.pids == 0 {
            return Err(AerieError::Config(
                "containers.pids is 0, which refuses every process".to_owned(),
            ));
        }
        for image in &self.images {
            if image.trim().is_empty() {
                return Err(AerieError::Config(
                    "containers.images holds an empty entry".to_owned(),
                ));
            }
        }
        if let Some(default) = &self.image {
            if default.trim().is_empty() {
                return Err(AerieError::Config(
                    "containers.image is empty; remove it to leave containers off".to_owned(),
                ));
            }
            if !self.images.iter().any(|allowed| allowed == default) {
                return Err(AerieError::Config(format!(
                    "containers.image {default} is not in containers.images, so every container job \
                     that asked for the default would be refused"
                )));
            }
        }
        Ok(())
    }
}

/// The files whose unapproved changes the agent reverts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistConfig {
    /// Absolute paths. An empty list turns the check off, which is the default:
    /// a machine that has not been told what to protect protects nothing.
    #[serde(default)]
    pub paths: Vec<String>,
    /// How often the running agent checks the protected paths, in seconds.
    ///
    /// Five seconds, because the check is a stat and a hash per file and the window a
    /// change can stay in place is the thing being shortened. Zero turns the watch off and
    /// leaves only the check after a job, which is what this machine did before the watcher
    /// existed.
    #[serde(default = "default_persist_interval")]
    pub interval_secs: u64,
    /// How many replaced baselines one path keeps, at least one.
    ///
    /// The newest previous copy is the one a rollback restores, so the floor is one however low
    /// this is set: a retention rule that removed the only rollback point would be worse than no
    /// retention. Raising it is the machine owner's decision here and nowhere else — the hub keeps
    /// no copy and cannot lower it.
    #[serde(default = "default_persist_history_keep")]
    pub history_keep: u64,
}

/// The default watch interval: five seconds.
fn default_persist_interval() -> u64 {
    5
}

/// How many replaced baselines one path keeps unless the config says otherwise.
pub const DEFAULT_PERSIST_HISTORY_KEEP: u64 = 10;

/// The default number of replaced baselines one path keeps.
fn default_persist_history_keep() -> u64 {
    DEFAULT_PERSIST_HISTORY_KEEP
}

impl Default for PersistConfig {
    /// Hand-written so that a config with no `persist` block still carries the
    /// default interval: `#[serde(default)]` on the field would have used the
    /// derived default and left the watch at zero, which is off.
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            interval_secs: default_persist_interval(),
            history_keep: default_persist_history_keep(),
        }
    }
}

impl AgentConfig {
    /// Loads the config from a path, or returns the default when the path is
    /// absent.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the file cannot be read or parsed,
    /// or when a field is unknown.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = std::fs::read_to_string(path)
            .map_err(|e| AerieError::Config(format!("read config: {e}")))?;
        let desktop = std::env::current_exe().is_ok_and(|path| {
            path.file_stem()
                .is_some_and(|name| name == "aerie-desktop-agent")
        });
        Self::parse_config(&text, desktop)
            .map_err(|e| AerieError::Config(format!("parse config: {e}")))
    }

    fn parse_config(text: &str, desktop: bool) -> serde_json::Result<Self> {
        let mut config: Self = serde_json::from_str(text)?;
        // Even an explicitly empty block is an operator decision to leave containers off.
        if desktop
            && serde_json::from_str::<serde_json::Value>(text)?
                .get("containers")
                .is_none()
        {
            config.containers.image = Some(DESKTOP_JOB_IMAGE.to_owned());
            config.containers.images.push(DESKTOP_JOB_IMAGE.to_owned());
        }
        Ok(config)
    }

    /// Checks the values that the agent cannot run without.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for a plaintext remote hub URL, an
    /// empty root entry, or an allowlist with only one side of a pair.
    pub fn validate(&self) -> Result<()> {
        if let Some(url) = &self.hub_url
            && !is_safe_hub_url(url)
        {
            return Err(AerieError::Config(format!(
                "the hub URL must use wss:// or a loopback address: {url}"
            )));
        }
        for root in &self.allowed_roots {
            if root.trim().is_empty() {
                return Err(AerieError::Config("an allowed root is empty".to_owned()));
            }
        }
        self.network_allowlist.validate()?;
        crate::sandbox::validate(&self.sandbox)?;
        self.containers.validate()?;
        if self.mode == AgentMode::Hardened {
            self.validate_hardened()?;
        }
        Ok(())
    }

    /// Checks the settings that hardened mode refuses.
    ///
    /// Every refusal names the setting and the fix, because an operator who
    /// chose hardened mode wants to know which line broke it.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for a job network with no namespace, no
    /// data directory, a root at the top of the machine, or an agent that runs
    /// as root.
    pub fn validate_hardened(&self) -> Result<()> {
        if self.egress != EgressMode::Netns {
            return Err(AerieError::Config(
                "hardened mode needs `egress` set to `netns`, because a job with the host network can reach the hub and the tailnet"
                    .to_owned(),
            ));
        }
        if self.data_dir.is_none() {
            return Err(AerieError::Config(
                "hardened mode needs a `data_dir`, so the identity and the job output live under a private directory".to_owned(),
            ));
        }
        if self.allowed_roots.is_empty() {
            return Err(AerieError::Config(
                "hardened mode needs explicit `allowed_roots`; an empty list leaves the policy to decide and the service user owns nothing"
                    .to_owned(),
            ));
        }
        for root in &self.allowed_roots {
            let trimmed = root.trim().trim_end_matches('/');
            if trimmed.is_empty() || FORBIDDEN_ROOTS.contains(&trimmed) {
                return Err(AerieError::Config(format!(
                    "hardened mode refuses `{root}` as a root; name the project directory instead"
                )));
            }
        }
        #[cfg(unix)]
        {
            if rustix::process::geteuid().as_raw() == 0 {
                return Err(AerieError::Config(
                    "hardened mode refuses to run as root; use a dedicated unprivileged user"
                        .to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Returns true when the hub URL is encrypted or loopback.
#[must_use]
pub fn is_safe_hub_url(url: &str) -> bool {
    url.starts_with("wss://")
        || url.starts_with("ws://127.0.0.1")
        || url.starts_with("ws://localhost")
        || url.starts_with("ws://[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a working Podman or Docker installation"]
    fn desktop_container_reads_only_the_live_shared_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cwd = root.join("aerie/workspaces/bot");
        let project = root.join("shared project");
        let sibling = root.join("private");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("document"), "shared").unwrap();
        std::fs::write(&sibling, "unshared").unwrap();
        let mut config = AgentConfig::parse_config("{}", true).unwrap();
        config.data_dir = Some(root.join("aerie/agent"));
        config.allowed_roots = vec![cwd.display().to_string(), project.display().to_string()];
        for shared in [true, false] {
            config.shared_project = shared.then(|| project.clone());
            let check = if shared {
                r#"test ! -e "$2" && test "$(cat "$1/document")" = shared && echo ok > "$1/result""#
            } else {
                r#"test ! -e "$1/document" && test ! -e "$2""#
            };
            let args = [
                "sh".into(),
                "-c".into(),
                check.into(),
                "check".into(),
                project.display().to_string(),
                sibling.display().to_string(),
            ];
            let command = crate::container::launch(
                &config,
                None,
                cwd.to_str().unwrap(),
                &args,
                if shared { "shared" } else { "revoked" },
                aerie_policy::NetworkPolicy::None,
            )
            .unwrap();
            let status = std::process::Command::new(&command[0])
                .args(&command[1..])
                .stdin(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "shared={shared}");
        }
        assert_eq!(
            std::fs::read_to_string(project.join("result")).unwrap(),
            "ok\n"
        );
    }

    #[test]
    fn desktop_jobs_default_to_one_pinned_image_only_when_unspecified() {
        let desktop = AgentConfig::parse_config("{}", true).unwrap();
        desktop.containers.validate().unwrap();
        assert_eq!(desktop.containers.images, [DESKTOP_JOB_IMAGE]);
        let selected = crate::container::image(&desktop.containers, Some("")).unwrap();
        assert_eq!(selected, DESKTOP_JOB_IMAGE);
        assert!(crate::container::is_pinned(&selected));
        assert!(crate::container::image(&desktop.containers, Some("other")).is_err());
        assert!(desktop.containers.desktop_image.is_none());
        assert!(
            !AgentConfig::parse_config("{}", false)
                .unwrap()
                .containers
                .enabled()
        );
        for explicit in [
            r#"{"containers":{}}"#,
            r#"{"containers":{"image":"custom","images":["custom"]}}"#,
        ] {
            assert_eq!(
                AgentConfig::parse_config(explicit, true).unwrap(),
                AgentConfig::parse_config(explicit, false).unwrap()
            );
        }
    }

    #[test]
    fn the_default_egress_mode_is_a_namespace() {
        assert_eq!(AgentConfig::default().egress, EgressMode::Netns);
        let text = r#"{"egress":"off"}"#;
        let parsed: AgentConfig = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.egress, EgressMode::Off);
    }

    #[test]
    fn default_is_valid() {
        assert!(AgentConfig::default().validate().is_ok());
    }

    #[test]
    fn a_plaintext_remote_hub_is_refused() {
        let config = AgentConfig {
            hub_url: Some("ws://hub.example.com:8787".to_owned()),
            ..AgentConfig::default()
        };
        assert!(config.validate().is_err());
    }

    fn hardened() -> AgentConfig {
        AgentConfig {
            mode: AgentMode::Hardened,
            data_dir: Some(std::path::PathBuf::from("/var/lib/aerie")),
            allowed_roots: vec!["/srv/project".to_owned()],
            ..AgentConfig::default()
        }
    }

    #[test]
    fn hardened_mode_accepts_a_narrow_config() {
        hardened().validate().unwrap();
    }

    #[test]
    fn hardened_mode_refuses_a_job_network() {
        let config = AgentConfig {
            egress: EgressMode::Off,
            ..hardened()
        };
        let error = config.validate().unwrap_err();
        assert!(error.message().contains("netns"), "{}", error.message());
    }

    #[test]
    fn hardened_mode_refuses_the_top_of_the_machine() {
        for root in ["/", "/root", "/home", "/home/", " "] {
            let config = AgentConfig {
                allowed_roots: vec![root.to_owned()],
                ..hardened()
            };
            assert!(config.validate().is_err(), "{root}");
        }
    }

    #[test]
    fn hardened_mode_refuses_an_empty_root_list() {
        let config = AgentConfig {
            allowed_roots: Vec::new(),
            ..hardened()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn hardened_mode_needs_a_data_directory() {
        let config = AgentConfig {
            data_dir: None,
            ..hardened()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn standard_mode_keeps_the_old_rules() {
        let config = AgentConfig {
            egress: EgressMode::Off,
            ..AgentConfig::default()
        };
        config.validate().unwrap();
    }

    #[test]
    fn a_secure_hub_is_accepted() {
        for url in ["wss://hub.tailnet.ts.net", "ws://127.0.0.1:8787"] {
            let config = AgentConfig {
                hub_url: Some(url.to_owned()),
                ..AgentConfig::default()
            };
            assert!(config.validate().is_ok(), "{url}");
        }
    }

    #[test]
    fn an_empty_root_is_refused() {
        let config = AgentConfig {
            allowed_roots: vec!["  ".to_owned()],
            ..AgentConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn a_config_file_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.json");
        let config = AgentConfig {
            machine_id: Some("m1".to_owned()),
            hub_url: Some("wss://hub.example".to_owned()),
            data_dir: Some(PathBuf::from("/var/lib/aerie")),
            hub_ca: Some(PathBuf::from("/etc/aerie/hub-ca.pem")),
            allowed_roots: vec!["/srv/app".to_owned()],
            shared_project: None,
            egress: EgressMode::Netns,
            mode: AgentMode::Hardened,
            clients: ClientsConfig::default(),
            network_allowlist: crate::nft::Allowlist {
                addresses: vec!["10.0.0.5".parse().unwrap()],
                ports: vec![443],
            },
            sandbox: crate::sandbox::Rules::hardened(),
            persist: PersistConfig {
                paths: vec!["/etc/ssh/sshd_config".to_owned()],
                interval_secs: 5,
                history_keep: 10,
            },
            containers: ContainerConfig {
                desktop_image: None,
                runtime: ContainerRuntime::Podman,
                image: Some("alpine:3.20".to_owned()),
                images: vec!["alpine:3.20".to_owned()],
                memory_mb: 512,
                cpus: 1.0,
                pids: 128,
            },
        };
        std::fs::write(&path, serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(AgentConfig::load(Some(&path)).unwrap(), config);
    }

    #[test]
    fn no_persistence_paths_means_no_protection() {
        let parsed: AgentConfig = serde_json::from_str(r#"{"egress":"off"}"#).unwrap();
        assert!(
            parsed.persist.paths.is_empty(),
            "a machine that was not told what to protect protects nothing"
        );
    }

    #[test]
    fn the_watch_interval_defaults_to_five_seconds_and_zero_turns_it_off() {
        let absent: AgentConfig = serde_json::from_str(r#"{"egress":"off"}"#).unwrap();
        assert_eq!(
            absent.persist.interval_secs, 5,
            "an agent that was not told an interval should watch every five seconds"
        );
        let off: AgentConfig =
            serde_json::from_str(r#"{"egress":"off","persist":{"interval_secs":0}}"#).unwrap();
        assert_eq!(
            off.persist.interval_secs, 0,
            "zero is the way back to the check after a job only"
        );
    }

    #[test]
    fn clients_are_off_when_the_field_is_absent() {
        let parsed: AgentConfig = serde_json::from_str(r#"{"egress":"off"}"#).unwrap();
        assert!(!parsed.clients.pty);
        assert!(!parsed.clients.files);
    }

    #[test]
    fn clients_parse_one_flag() {
        let parsed: AgentConfig = serde_json::from_str(r#"{"clients":{"pty":true}}"#).unwrap();
        assert!(parsed.clients.pty);
        assert!(!parsed.clients.files);
    }

    #[test]
    fn the_sandbox_defaults_when_the_field_is_absent() {
        let parsed: AgentConfig = serde_json::from_str(r#"{"egress":"off"}"#).unwrap();
        assert!(parsed.sandbox.no_new_privs);
        assert_eq!(parsed.sandbox.cpu_seconds, None);
    }

    #[test]
    fn a_sandbox_without_no_new_privs_fails_validation() {
        let parsed: AgentConfig =
            serde_json::from_str(r#"{"sandbox":{"no_new_privs":false}}"#).unwrap();
        assert!(parsed.validate().is_err());
    }

    #[test]
    fn a_network_allowlist_parses() {
        let parsed: AgentConfig = serde_json::from_str(
            r#"{"network_allowlist":{"addresses":["10.0.0.5"],"ports":[443]}}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.network_allowlist.addresses,
            vec!["10.0.0.5".parse::<std::net::IpAddr>().unwrap()]
        );
        assert_eq!(parsed.network_allowlist.ports, vec![443]);
        parsed.validate().unwrap();
    }

    #[test]
    fn a_bad_allowlist_address_fails() {
        let text = r#"{"network_allowlist":{"addresses":["not-an-address"],"ports":[443]}}"#;
        let error = serde_json::from_str::<AgentConfig>(text).unwrap_err();
        assert!(error.to_string().contains("address"), "{error}");
    }

    #[test]
    fn a_half_allowlist_fails_validation() {
        let config = AgentConfig {
            network_allowlist: crate::nft::Allowlist {
                addresses: vec!["10.0.0.5".parse().unwrap()],
                ports: Vec::new(),
            },
            ..AgentConfig::default()
        };
        let error = config.validate().unwrap_err();
        assert!(
            error.message().contains("network_allowlist"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.json");
        std::fs::write(&path, r#"{"surprise": 1}"#).unwrap();
        assert!(AgentConfig::load(Some(&path)).is_err());
    }
}
