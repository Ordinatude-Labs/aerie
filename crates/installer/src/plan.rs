//! The installation plan.
//!
//! The wizard does not run commands as it goes. It first turns the answers and
//! the facts on the machine into a plan: an ordered list of steps, each with the
//! exact actions it will take. `--dry-run` prints the plan and stops, so the
//! operator can read what will happen before anything does.
//!
//! A plan is refused when a fact makes it unsafe: no Tailscale certificate, no
//! MagicDNS name, Funnel enabled, a busy port, or a data directory that another
//! user can read. The refusal names the check, so the operator can fix it.

use std::path::Path;

use aerie_core::{AerieError, Result};

use crate::preflight::State;
use crate::tailscale::{self, Readiness};

/// One step of an installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// The checks that change nothing.
    Preflight,
    /// Install, log in, or verify Tailscale.
    Tailscale,
    /// Create the group and the user that run the service.
    ServiceUser,
    /// Create the store, the owner, and the data directory.
    Store,
    /// Create the master key and print the recovery key.
    Keys,
    /// Publish the hub over the tailnet.
    Serve,
    /// Issue the first enrolment token.
    Enrolment,
    /// Write the agent config.
    AgentConfig,
    /// Enrol this machine with the hub.
    AgentEnrol,
    /// Check the agent after enrolment.
    AgentDoctor,
    /// Re-run the checks that drift.
    RepairStore,
    /// Re-install the service units from the package.
    RepairUnits,
    /// Stop the services before anything is removed.
    UninstallService,
    /// Remove the units and the binaries.
    UninstallFiles,
    /// Remove the data directory.
    UninstallData,
}

impl Step {
    /// Returns the title that the plan prints.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Preflight => "Checks that change nothing",
            Self::Tailscale => "Tailscale",
            Self::ServiceUser => "Service user",
            Self::Store => "Store and owner",
            Self::Keys => "Master key and recovery key",
            Self::Serve => "Publish over the tailnet",
            Self::Enrolment => "First enrolment token",
            Self::AgentConfig => "Agent config",
            Self::AgentEnrol => "Enrol this machine",
            Self::AgentDoctor => "Agent doctor",
            Self::RepairStore => "Store integrity",
            Self::RepairUnits => "Service units",
            Self::UninstallService => "Stop the services",
            Self::UninstallFiles => "Remove the units and the binaries",
            Self::UninstallData => "Data directory",
        }
    }
}

/// Where the standard input of a command comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stdin {
    /// Nothing. The child sees an empty pipe, so it cannot block on a terminal.
    Empty,
    /// The password that the operator supplied. The installer never prints it.
    Password,
    /// The one-time enrolment token. The installer never prints it.
    Token,
}

/// One action of a step.
///
/// The plan holds actions and not sentences, because `--apply` runs the same
/// list that `--dry-run` prints. A sentence cannot be run, and a second list
/// would drift from the first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Create a directory, with a mode that no other user can read.
    MakeDir {
        /// The path.
        path: String,
        /// The mode, in octal.
        mode: u32,
    },
    /// Run a program. A failure stops the install.
    Run {
        /// The program.
        program: String,
        /// The arguments.
        args: Vec<String>,
        /// Where the standard input comes from.
        stdin: Stdin,
    },
    /// A step for a person. The installer prints it and carries on.
    Manual {
        /// What to do.
        note: String,
    },
    /// Write a file, with a mode that no other user can read.
    ///
    /// The contents are part of the action, because `--apply` writes exactly
    /// what the plan holds. `render` never prints them: the file may hold a
    /// path or a URL that the operator already knows.
    WriteFile {
        /// The path.
        path: String,
        /// The mode, in octal.
        mode: u32,
        /// The contents.
        contents: String,
        /// The user that owns the file, when the service user is present.
        owner: Option<String>,
    },
    /// Remove one file. A missing file is not an error.
    RemoveFile {
        /// The path.
        path: String,
    },
    /// Remove a directory and everything under it.
    RemoveDir {
        /// The path.
        path: String,
    },
}

impl Action {
    /// Renders the action for `--dry-run`.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::MakeDir { path, mode } => format!("create {path} with mode {mode:o}"),
            Self::WriteFile {
                path,
                mode,
                owner: Some(owner),
                ..
            } => format!("write {path} with mode {mode:o} and owner {owner}"),
            Self::WriteFile { path, mode, .. } => format!("write {path} with mode {mode:o}"),
            Self::RemoveFile { path } | Self::RemoveDir { path } => format!("remove {path}"),
            Self::Run { program, args, .. } => {
                if args.is_empty() {
                    program.clone()
                } else {
                    format!("{program} {}", args.join(" "))
                }
            }
            Self::Manual { note } => note.clone(),
        }
    }

    /// Returns true when the action reads the password.
    #[must_use]
    pub const fn reads_password(&self) -> bool {
        matches!(
            self,
            Self::Run {
                stdin: Stdin::Password,
                ..
            }
        )
    }

    /// Returns true when the action reads the enrolment token.
    #[must_use]
    pub const fn reads_token(&self) -> bool {
        matches!(
            self,
            Self::Run {
                stdin: Stdin::Token,
                ..
            }
        )
    }

    /// Returns a command action for the hub binary.
    fn hub(data_dir: &str, args: &[&str], stdin: Stdin, facts: RunFacts) -> Self {
        let mut full = vec!["--data-dir".to_owned(), data_dir.to_owned()];
        full.extend(args.iter().map(|arg| (*arg).to_owned()));
        let mut argv = vec!["aerie-hub".to_owned()];
        argv.extend(full);
        Self::from_argv(as_service_user(argv, facts), stdin)
    }

    /// Returns a command action from a full argv.
    fn from_argv(argv: Vec<String>, stdin: Stdin) -> Self {
        let mut parts = argv.into_iter();
        let program = parts.next().unwrap_or_default();
        Self::Run {
            program,
            args: parts.collect(),
            stdin,
        }
    }

    /// Returns a command action for the agent binary.
    fn agent(config_path: &str, args: &[&str], stdin: Stdin, facts: RunFacts) -> Self {
        let mut full = vec!["--config".to_owned(), config_path.to_owned()];
        full.extend(args.iter().map(|arg| (*arg).to_owned()));
        let mut argv = vec!["aerie-agent".to_owned()];
        argv.extend(full);
        Self::from_argv(as_service_user(argv, facts), stdin)
    }

    /// Returns a note action.
    fn note(text: impl Into<String>) -> Self {
        Self::Manual { note: text.into() }
    }
}

/// The name of the group and the user that run the service.
pub const SERVICE_ACCOUNT: &str = "aerie";

/// The mode of a data directory that the service user owns.
pub const SERVICE_DATA_MODE: u32 = 0o750;

/// The mode of a config file that the service user owns.
pub const SERVICE_CONFIG_MODE: u32 = 0o640;

/// The mode of a file that holds a key.
///
/// The installer writes no key file. The hub writes the master key with this
/// mode, and the value is here so a later step uses the same number.
pub const SERVICE_KEY_MODE: u32 = 0o600;

/// The facts about the service account that a plan needs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ServiceAccount {
    /// True when the group exists on the host.
    pub group: bool,
    /// True when the user exists on the host.
    pub user: bool,
}

impl ServiceAccount {
    /// Reads the account files of the host.
    #[must_use]
    pub fn detect() -> Self {
        Self {
            group: account_exists(Path::new("/etc/group"), SERVICE_ACCOUNT),
            user: account_exists(Path::new("/etc/passwd"), SERVICE_ACCOUNT),
        }
    }
}

/// The facts that decide whether a command runs as the service user.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunFacts {
    /// True when the install is hardened.
    pub hardened: bool,
    /// True when the installer runs as root.
    pub root: bool,
}

impl RunFacts {
    /// Reads the mode and the effective user of this process.
    #[must_use]
    pub fn detect(mode: AgentMode) -> Self {
        Self {
            hardened: mode == AgentMode::Hardened,
            root: is_root(),
        }
    }
}

/// Returns true when this process has the effective user ID of root.
#[cfg(unix)]
fn is_root() -> bool {
    rustix::process::geteuid().as_raw() == 0
}

/// Returns false when the host has no Unix user IDs.
#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

/// Wraps an argv so it runs as the service user.
///
/// The argv is unchanged for a standard install and for a run that is not
/// root, because the invoking user already owns the files that it writes.
/// Otherwise the command runs through `sudo -u aerie`: `sudo -u` keeps the
/// environment of the service user minimal, and `-H` avoids a home directory
/// that does not exist.
#[must_use]
pub fn as_service_user(argv: Vec<String>, facts: RunFacts) -> Vec<String> {
    if !facts.hardened || !facts.root {
        return argv;
    }
    let mut wrapped = vec![
        "sudo".to_owned(),
        "-u".to_owned(),
        SERVICE_ACCOUNT.to_owned(),
        "-H".to_owned(),
        "--".to_owned(),
    ];
    wrapped.extend(argv);
    wrapped
}

/// Returns true when a colon separated account file names the account.
///
/// The installer reads the file and does not run `getent`, so a test can point
/// it at a fake file.
#[must_use]
pub fn account_exists(file: &Path, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    text.lines()
        .any(|line| line.split(':').next().is_some_and(|field| field == name))
}

/// Returns the actions that create the group and the user.
///
/// A second run finds the account and reports a note, so it changes nothing.
fn service_user_actions(account: &ServiceAccount, data_dir: &str) -> Vec<Action> {
    let mut actions = Vec::new();
    if account.group {
        actions.push(Action::note(format!(
            "the group {SERVICE_ACCOUNT} exists; it stays as it is"
        )));
    } else {
        actions.push(Action::Run {
            program: "groupadd".to_owned(),
            args: vec!["--system".to_owned(), SERVICE_ACCOUNT.to_owned()],
            stdin: Stdin::Empty,
        });
    }
    if account.user {
        actions.push(Action::note(format!(
            "the user {SERVICE_ACCOUNT} exists; it stays as it is"
        )));
    } else {
        actions.push(Action::Run {
            program: "useradd".to_owned(),
            args: vec![
                "--system".to_owned(),
                "--gid".to_owned(),
                SERVICE_ACCOUNT.to_owned(),
                "--home-dir".to_owned(),
                data_dir.to_owned(),
                "--shell".to_owned(),
                "/usr/sbin/nologin".to_owned(),
                SERVICE_ACCOUNT.to_owned(),
            ],
            stdin: Stdin::Empty,
        });
    }
    actions
}

/// Returns the action that gives the store files to the service user.
///
/// This is the repair for a store that an older installer created as root.
fn store_chown(data_dir: &str) -> Action {
    Action::Run {
        program: "chown".to_owned(),
        args: vec![
            "-R".to_owned(),
            format!("{SERVICE_ACCOUNT}:{SERVICE_ACCOUNT}"),
            data_dir.to_owned(),
        ],
        stdin: Stdin::Empty,
    }
}

/// Returns a note that names the user that runs the hub commands.
fn service_user_note() -> Action {
    Action::note(format!(
        "the store, key, and token commands run as {SERVICE_ACCOUNT}; sudo -u names it in each command"
    ))
}

/// Returns the actions that give the data directory to the service user.
fn service_data_actions(data_dir: &str) -> Vec<Action> {
    vec![
        Action::Run {
            program: "chown".to_owned(),
            args: vec![
                format!("{SERVICE_ACCOUNT}:{SERVICE_ACCOUNT}"),
                data_dir.to_owned(),
            ],
            stdin: Stdin::Empty,
        },
        // 0750 lets a member of the group read a device without giving the
        // world anything.
        Action::Run {
            program: "chmod".to_owned(),
            args: vec![format!("{SERVICE_DATA_MODE:o}"), data_dir.to_owned()],
            stdin: Stdin::Empty,
        },
    ]
}

/// The answers that the operator gives, or that the defaults fill in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answers {
    /// The data directory.
    pub data_dir: String,
    /// The loopback port that the hub binds.
    pub port: u16,
    /// True when the hub is published over Tailscale.
    pub tailscale: bool,
    /// The owner name for the first account.
    pub owner: String,
    /// True when the installer must not ask anything.
    pub non_interactive: bool,
    /// How much the installation trusts the other users of the host.
    pub mode: AgentMode,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            data_dir: "/var/lib/aerie".to_owned(),
            port: 8787,
            tailscale: true,
            owner: "owner".to_owned(),
            non_interactive: false,
            mode: AgentMode::Standard,
        }
    }
}

/// One step with the actions it will take.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedStep {
    /// The step.
    pub step: Step,
    /// The actions, in order.
    pub actions: Vec<Action>,
}

/// The whole plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    /// The steps, in order.
    pub steps: Vec<PlannedStep>,
    /// The base URL that the hub will be served at, when Tailscale is on.
    pub base_url: Option<String>,
}

impl Plan {
    /// Returns true when a step reads the owner password.
    #[must_use]
    pub fn needs_password(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.actions.iter().any(Action::reads_password))
    }

    /// Returns true when a step reads the enrolment token.
    #[must_use]
    pub fn needs_token(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.actions.iter().any(Action::reads_token))
    }

    /// Renders the plan for `--dry-run`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (index, step) in self.steps.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", index + 1, step.step.title()));
            for action in &step.actions {
                let label = match action {
                    Action::Manual { .. } => "you: ",
                    Action::MakeDir { .. }
                    | Action::Run { .. }
                    | Action::WriteFile { .. }
                    | Action::RemoveFile { .. }
                    | Action::RemoveDir { .. } => "run: ",
                };
                out.push_str(&format!("   - {label}{}\n", action.render()));
            }
        }
        if let Some(url) = &self.base_url {
            out.push_str(&format!("The hub will answer at {url}\n"));
        }
        out
    }
}

/// Builds the plan.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the facts make the install unsafe, and
/// [`AerieError::Invalid`] when an answer is impossible.
pub fn build(answers: &Answers, readiness: Option<&Readiness>) -> Result<Plan> {
    build_with(answers, readiness, &ServiceAccount::detect())
}

/// Builds the plan from the facts that the caller supplies.
///
/// The caller passes the service account facts, so a test can supply them
/// without a host that has the account.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the facts make the install unsafe, and
/// [`AerieError::Invalid`] when an answer is impossible.
pub fn build_with(
    answers: &Answers,
    readiness: Option<&Readiness>,
    account: &ServiceAccount,
) -> Result<Plan> {
    build_with_facts(answers, readiness, account, RunFacts::detect(answers.mode))
}

/// Builds the plan from the account facts and the run facts.
///
/// The caller passes the run facts, so a test can supply root or a mode
/// without the host that runs it.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the facts make the install unsafe, and
/// [`AerieError::Invalid`] when an answer is impossible.
pub fn build_with_facts(
    answers: &Answers,
    readiness: Option<&Readiness>,
    account: &ServiceAccount,
    facts: RunFacts,
) -> Result<Plan> {
    validate_answers(answers)?;

    let mut steps = Vec::new();
    steps.push(PlannedStep {
        step: Step::Preflight,
        actions: vec![
            Action::note(format!(
                "the checks ran before the plan was built: port {} is free on loopback and {} is safe",
                answers.port, answers.data_dir
            )),
            Action::note("the master key method is verified before any secret is written"),
        ],
    });

    let (base_url, tailscale_step) = tailscale_step(answers, readiness)?;
    if let Some(step) = tailscale_step {
        steps.push(step);
    }

    if answers.mode == AgentMode::Hardened {
        steps.push(PlannedStep {
            step: Step::ServiceUser,
            actions: service_user_actions(account, &answers.data_dir),
        });
    }

    steps.push(store_step(answers, facts));
    steps.push(PlannedStep {
        step: Step::Keys,
        actions: vec![
            Action::note("the store step prints the recovery key once: store it offline"),
            Action::hub(&answers.data_dir, &["key", "status"], Stdin::Empty, facts),
        ],
    });
    if answers.tailscale {
        steps.push(PlannedStep {
            step: Step::Serve,
            actions: vec![Action::note(format!(
                "the hub binds 127.0.0.1:{} and the tailnet terminates TLS; start it with `aerie-hub serve`",
                answers.port
            ))],
        });
    }
    steps.push(enrolment_step(answers, facts));

    Ok(Plan { steps, base_url })
}

/// Checks the answers that every plan needs.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a required answer is empty or zero.
fn validate_answers(answers: &Answers) -> Result<()> {
    if answers.port == 0 {
        return Err(AerieError::Invalid("the port must not be zero".to_owned()));
    }
    if answers.data_dir.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the data directory must not be empty".to_owned(),
        ));
    }
    if answers.owner.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the owner must not be empty".to_owned(),
        ));
    }
    Ok(())
}

/// Returns the base URL and the Tailscale step, when Tailscale is selected.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when Tailscale is selected but was not
/// inspected or is blocked.
fn tailscale_step(
    answers: &Answers,
    readiness: Option<&Readiness>,
) -> Result<(Option<String>, Option<PlannedStep>)> {
    if !answers.tailscale {
        return Ok((None, None));
    }
    let ready = readiness.ok_or_else(|| {
        AerieError::Config("Tailscale is selected but the node was not inspected".to_owned())
    })?;
    ready.blocker()?;
    let base_url = ready.base_url()?;
    let mut actions = Vec::new();
    if ready.tailnet.backend != tailscale::Backend::Running {
        actions.push(Action::note(
            "run `tailscale up --shields-up` and complete the login",
        ));
    }
    actions.push(Action::Run {
        program: "tailscale".to_owned(),
        args: tailscale::serve_args(answers.port),
        stdin: Stdin::Empty,
    });
    actions.push(Action::note(
        "verify the HTTPS endpoint answers with the node certificate",
    ));
    Ok((
        Some(base_url),
        Some(PlannedStep {
            step: Step::Tailscale,
            actions,
        }),
    ))
}

/// Builds the store step, which reports an existing store or creates one.
fn store_step(answers: &Answers, facts: RunFacts) -> PlannedStep {
    if store_exists(&answers.data_dir) {
        let mut actions = vec![Action::note(format!(
            "{} already holds a store; the owner and the master key stay as they are",
            answers.data_dir
        ))];
        if answers.mode == AgentMode::Hardened {
            actions.push(store_chown(&answers.data_dir));
        }
        if facts.hardened && facts.root {
            actions.push(service_user_note());
        }
        return PlannedStep {
            step: Step::Store,
            actions,
        };
    }
    let mut actions = vec![Action::MakeDir {
        path: answers.data_dir.clone(),
        mode: 0o700,
    }];
    if answers.mode == AgentMode::Hardened {
        actions.extend(service_data_actions(&answers.data_dir));
    }
    actions.push(Action::hub(
        &answers.data_dir,
        &[
            "store",
            "init",
            "--owner",
            answers.owner.as_str(),
            "--password-stdin",
        ],
        Stdin::Password,
        facts,
    ));
    if answers.mode == AgentMode::Hardened {
        actions.push(store_chown(&answers.data_dir));
    }
    if facts.hardened && facts.root {
        actions.push(service_user_note());
    }
    PlannedStep {
        step: Step::Store,
        actions,
    }
}

/// Builds the enrolment step, which issues a token only for a new store.
fn enrolment_step(answers: &Answers, facts: RunFacts) -> PlannedStep {
    let action = if store_exists(&answers.data_dir) {
        Action::note(
            "run `aerie-hub machine token --lifetime 3600` when a machine joins; this run issues none",
        )
    } else {
        Action::hub(
            &answers.data_dir,
            &["machine", "token", "--lifetime", "3600"],
            Stdin::Empty,
            facts,
        )
    };
    PlannedStep {
        step: Step::Enrolment,
        actions: vec![action],
    }
}

/// Where a package installs the systemd units.
pub const SYSTEMD_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// The units that the packages carry.
pub const UNIT_FILES: [&str; 2] = ["aerie-hub.service", "aerie-agent.service"];

/// The programs that the packages install.
pub const BINARY_FILES: [&str; 3] = ["aerie-hub", "aerie-agent", "aerie-install"];

/// The name of the agent config file under its data directory.
pub const AGENT_CONFIG_FILE: &str = "agent.json";

/// How much the agent trusts the other users of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentMode {
    /// The agent runs as the invoking user, with policy and approvals.
    Standard,
    /// The agent runs in a network namespace with explicit roots and a private
    /// data directory.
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

    /// Parses the name that the command line takes.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text names no mode.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "standard" => Ok(Self::Standard),
            "hardened" => Ok(Self::Hardened),
            _ => Err(AerieError::Invalid(format!(
                "`{text}` is not an agent mode; use standard or hardened"
            ))),
        }
    }
}

/// The answers that the operator gives for an agent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentAnswers {
    /// The hub URL. It must be `wss://` or loopback.
    pub hub_url: String,
    /// The agent data directory.
    pub data_dir: String,
    /// The roots where a job may read and write.
    pub allowed_roots: Vec<String>,
    /// The mode that the installer writes into the config.
    pub mode: AgentMode,
    /// True when an existing config may be replaced.
    pub repair: bool,
}

/// Builds the plan for a machine that joins a hub.
///
/// The token is never part of the plan. The enrol step reads it on standard
/// input, so the process list and the plan output never hold it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty value, an unsafe hub URL, or a
/// root that hardened mode refuses, and [`AerieError::Config`] when the config
/// exists and `repair` is false.
pub fn build_agent(answers: &AgentAnswers) -> Result<Plan> {
    build_agent_with(answers, &ServiceAccount::detect())
}

/// Builds the agent plan from the facts that the caller supplies.
///
/// The caller passes the service account facts, so a test can supply them
/// without a host that has the account.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty value, an unsafe hub URL, or a
/// root that hardened mode refuses, and [`AerieError::Config`] when the config
/// exists and `repair` is false.
pub fn build_agent_with(answers: &AgentAnswers, account: &ServiceAccount) -> Result<Plan> {
    let roots = validated_roots(answers)?;
    let config_path = Path::new(&answers.data_dir)
        .join(AGENT_CONFIG_FILE)
        .display()
        .to_string();
    if Path::new(&config_path).exists() && !answers.repair {
        return Err(AerieError::Config(format!(
            "{config_path} already exists; pass --repair to replace it"
        )));
    }

    let config_actions = agent_config_actions(answers, &roots, &config_path)?;

    let mut steps = Vec::new();
    if answers.mode == AgentMode::Hardened {
        steps.push(PlannedStep {
            step: Step::ServiceUser,
            actions: service_user_actions(account, &answers.data_dir),
        });
    }
    steps.push(PlannedStep {
        step: Step::AgentConfig,
        actions: config_actions,
    });
    steps.push(PlannedStep {
        step: Step::AgentEnrol,
        actions: vec![Action::agent(
            &config_path,
            &["enrol", "--hub", answers.hub_url.as_str(), "--token-stdin"],
            Stdin::Token,
            RunFacts::detect(answers.mode),
        )],
    });
    steps.push(PlannedStep {
        step: Step::AgentDoctor,
        actions: vec![Action::agent(
            &config_path,
            &["doctor"],
            Stdin::Empty,
            RunFacts::detect(answers.mode),
        )],
    });
    Ok(Plan {
        steps,
        base_url: None,
    })
}

/// Checks the agent answers and returns the trimmed allowed roots.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty value, an unsafe hub URL, or a
/// root that hardened mode refuses.
fn validated_roots(answers: &AgentAnswers) -> Result<Vec<String>> {
    if answers.hub_url.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the hub URL must not be empty".to_owned(),
        ));
    }
    if !safe_hub_url(&answers.hub_url) {
        return Err(AerieError::Invalid(format!(
            "the hub URL must use wss:// or a loopback address: {}",
            answers.hub_url
        )));
    }
    if answers.data_dir.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the data directory must not be empty".to_owned(),
        ));
    }
    let roots: Vec<String> = answers
        .allowed_roots
        .iter()
        .map(|root| root.trim().to_owned())
        .collect();
    if roots.is_empty() {
        return Err(AerieError::Invalid(
            "the agent needs at least one allowed root; an empty list refuses every path"
                .to_owned(),
        ));
    }
    if roots.iter().any(|root| root.is_empty() || root == "/") {
        return Err(AerieError::Invalid(
            "an allowed root must name a project directory, not the top of the machine".to_owned(),
        ));
    }
    if answers.mode == AgentMode::Hardened {
        for root in &roots {
            if matches!(root.trim_end_matches('/'), "/root" | "/home") {
                return Err(AerieError::Invalid(format!(
                    "hardened mode refuses `{root}` as a root; name the project directory instead"
                )));
            }
        }
    }
    Ok(roots)
}

/// Builds the actions that write the agent config.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the config cannot be rendered.
fn agent_config_actions(
    answers: &AgentAnswers,
    roots: &[String],
    config_path: &str,
) -> Result<Vec<Action>> {
    let mut config_actions = Vec::new();
    if answers.repair && Path::new(config_path).exists() {
        config_actions.push(Action::note(format!(
            "{config_path} exists and --repair was given, so it is replaced"
        )));
    }
    config_actions.push(Action::MakeDir {
        path: answers.data_dir.clone(),
        mode: 0o700,
    });
    let (mode, owner) = if answers.mode == AgentMode::Hardened {
        config_actions.extend(service_data_actions(&answers.data_dir));
        // The config holds no key, so the group may read it. A file that
        // holds a key keeps 0600.
        (SERVICE_CONFIG_MODE, Some(SERVICE_ACCOUNT.to_owned()))
    } else {
        // Standard mode keeps the current behaviour: the config stays private
        // to the invoking user.
        (0o600, None)
    };
    config_actions.push(Action::WriteFile {
        path: config_path.to_owned(),
        mode,
        contents: agent_config_json(answers, roots)?,
        owner,
    });
    Ok(config_actions)
}

/// Returns true when the hub URL is encrypted or loopback.
fn safe_hub_url(url: &str) -> bool {
    url.starts_with("wss://")
        || url.starts_with("ws://127.0.0.1")
        || url.starts_with("ws://localhost")
        || url.starts_with("ws://[::1]")
}

/// Renders the config that `aerie-agent` loads.
fn agent_config_json(answers: &AgentAnswers, roots: &[String]) -> Result<String> {
    let value = serde_json::json!({
        "hub_url": answers.hub_url.as_str(),
        "data_dir": answers.data_dir.as_str(),
        "allowed_roots": roots,
        "egress": "netns",
        "mode": answers.mode.as_str(),
    });
    serde_json::to_string_pretty(&value)
        .map_err(|e| AerieError::Internal(format!("build the agent config: {e}")))
}

/// The answers that the operator gives for a repair.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairAnswers {
    /// The data directory that holds the store.
    pub data_dir: String,
    /// The directory that holds the unit files in the package, when it exists.
    pub unit_dir: Option<String>,
    /// The install mode, which decides whether the commands run as the
    /// service user.
    pub mode: AgentMode,
}

/// Builds the plan that re-runs only the steps that drift.
///
/// The store, the owner, and the master key stay as they are. No token is
/// issued, and a missing store is refused rather than created.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty data directory, and
/// [`AerieError::Config`] when there is no store to repair.
pub fn build_repair(answers: &RepairAnswers) -> Result<Plan> {
    if answers.data_dir.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the data directory must not be empty".to_owned(),
        ));
    }
    if !store_exists(&answers.data_dir) {
        return Err(AerieError::Config(format!(
            "{} holds no store; run the install first",
            answers.data_dir
        )));
    }

    let store_actions = vec![
        Action::MakeDir {
            path: answers.data_dir.clone(),
            mode: 0o700,
        },
        Action::hub(
            &answers.data_dir,
            &["doctor"],
            Stdin::Empty,
            RunFacts::detect(answers.mode),
        ),
        Action::note("the store, the owner, and the master key stay as they are"),
    ];

    let unit_actions = match &answers.unit_dir {
        Some(dir) => {
            let present: Vec<&str> = UNIT_FILES
                .iter()
                .copied()
                .filter(|unit| Path::new(dir).join(unit).is_file())
                .collect();
            if present.len() == UNIT_FILES.len() {
                unit_install_actions(dir)
            } else {
                vec![Action::note(format!(
                    "{dir} carries no complete set of unit files; the units stay as they are"
                ))]
            }
        }
        None => vec![Action::note(
            "the package carries no unit files; the units stay as they are",
        )],
    };

    Ok(Plan {
        steps: vec![
            PlannedStep {
                step: Step::RepairStore,
                actions: store_actions,
            },
            PlannedStep {
                step: Step::RepairUnits,
                actions: unit_actions,
            },
        ],
        base_url: None,
    })
}

/// Returns the actions that copy the units from a package into place.
fn unit_install_actions(source_dir: &str) -> Vec<Action> {
    let mut actions = Vec::new();
    for unit in UNIT_FILES {
        actions.push(Action::Run {
            program: "install".to_owned(),
            args: vec![
                "-m".to_owned(),
                "0644".to_owned(),
                Path::new(source_dir).join(unit).display().to_string(),
                Path::new(SYSTEMD_UNIT_DIR).join(unit).display().to_string(),
            ],
            stdin: Stdin::Empty,
        });
    }
    actions.push(Action::Run {
        program: "systemctl".to_owned(),
        args: vec!["daemon-reload".to_owned()],
        stdin: Stdin::Empty,
    });
    actions
}

/// The answers that the operator gives for an uninstall.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UninstallAnswers {
    /// The data directory that holds the store and the master key.
    pub data_dir: String,
    /// True when the units and the binaries may be removed.
    pub purge: bool,
    /// True when the data directory may be removed.
    pub purge_data: bool,
    /// The directory that holds the installed units.
    pub unit_dir: String,
    /// The directory that holds the installed binaries.
    pub binary_dir: String,
}

/// Builds the plan that removes what the installer added.
///
/// The service stops first. The plan removes only paths that exist, so it
/// prints exactly what it will remove. The data directory stays unless
/// `purge_data` is true, because the master key lives there.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty data directory.
pub fn build_uninstall(answers: &UninstallAnswers) -> Result<Plan> {
    if answers.data_dir.trim().is_empty() {
        return Err(AerieError::Invalid(
            "the data directory must not be empty".to_owned(),
        ));
    }

    Ok(Plan {
        steps: vec![
            PlannedStep {
                step: Step::UninstallService,
                actions: uninstall_service_actions(answers),
            },
            PlannedStep {
                step: Step::UninstallFiles,
                actions: uninstall_file_actions(answers),
            },
            PlannedStep {
                step: Step::UninstallData,
                actions: uninstall_data_actions(answers),
            },
        ],
        base_url: None,
    })
}

/// Builds the actions that stop the services before anything is removed.
fn uninstall_service_actions(answers: &UninstallAnswers) -> Vec<Action> {
    let mut service_actions = Vec::new();
    for unit in UNIT_FILES {
        if Path::new(&answers.unit_dir).join(unit).is_file() {
            service_actions.push(Action::Run {
                program: "systemctl".to_owned(),
                args: vec!["stop".to_owned(), unit.to_owned()],
                stdin: Stdin::Empty,
            });
        }
    }
    if service_actions.is_empty() {
        service_actions.push(Action::note(format!(
            "{} holds no unit files, so no service is running",
            answers.unit_dir
        )));
    } else {
        service_actions.push(Action::note(
            "each service stops before anything is removed",
        ));
    }
    service_actions
}

/// Builds the actions that remove the units and the binaries.
fn uninstall_file_actions(answers: &UninstallAnswers) -> Vec<Action> {
    if !answers.purge {
        return vec![Action::note(
            "the units and the binaries stay; add --purge to remove them",
        )];
    }
    let mut file_actions = Vec::new();
    for unit in UNIT_FILES {
        let path = Path::new(&answers.unit_dir).join(unit);
        if path.is_file() {
            file_actions.push(Action::RemoveFile {
                path: path.display().to_string(),
            });
        }
    }
    for binary in BINARY_FILES {
        let path = Path::new(&answers.binary_dir).join(binary);
        if path.is_file() {
            file_actions.push(Action::RemoveFile {
                path: path.display().to_string(),
            });
        }
    }
    if file_actions.is_empty() {
        file_actions.push(Action::note("there is no unit or binary to remove"));
    }
    file_actions
}

/// Builds the actions that remove or keep the data directory.
fn uninstall_data_actions(answers: &UninstallAnswers) -> Vec<Action> {
    let path = Path::new(&answers.data_dir);
    if answers.purge_data {
        if path.is_dir() {
            return vec![
                Action::note("the store and the master key are removed with this directory"),
                Action::RemoveDir {
                    path: answers.data_dir.clone(),
                },
            ];
        }
        return vec![Action::note(format!(
            "{} does not exist, so there is nothing to remove",
            answers.data_dir
        ))];
    }
    if path.is_dir() {
        return vec![Action::note(format!(
            "{} stays because the master key lives there; add --purge-data to remove it",
            answers.data_dir
        ))];
    }
    vec![Action::note(format!(
        "{} does not exist, so there is nothing to remove",
        answers.data_dir
    ))]
}

/// Turns failed checks into an error, so a plan is never built on a broken host.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a check failed.
pub fn require_pass(checks: &[crate::preflight::Check]) -> Result<()> {
    let failures: Vec<&crate::preflight::Check> = checks
        .iter()
        .filter(|check| check.state == State::Fail)
        .collect();
    if failures.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = failures.iter().map(|check| check.name.as_str()).collect();
    Err(AerieError::Config(format!(
        "these checks failed: {}",
        names.join(", ")
    )))
}

/// Returns true when the data directory already holds a store.
///
/// A second run of the installer must not try to create a second owner. It
/// reports the store as it is and continues with the remaining steps.
#[must_use]
pub fn store_exists(data_dir: &str) -> bool {
    Path::new(data_dir).join("aerie.db").is_file()
}

/// Returns true when the data directory is on a filesystem that a service can
/// write to. Diagnostic only; the installer creates it when it is missing.
#[must_use]
pub fn data_dir_exists(data_dir: &str) -> bool {
    Path::new(data_dir).is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preflight::Check;

    const RUNNING: &str = r#"{
      "BackendState": "Running",
      "MagicDNSSuffix": "example.ts.net",
      "Self": {"DNSName": "hub.example.ts.net.", "TailscaleIPs": ["100.64.0.1"]},
      "CertDomains": ["hub.example.ts.net"],
      "AllowFunnel": {"hub.example.ts.net:443": false}
    }"#;

    fn ready() -> Readiness {
        tailscale::parse_status(RUNNING).unwrap()
    }

    #[test]
    fn a_ready_host_gets_a_full_plan() {
        let plan = build(&Answers::default(), Some(&ready())).unwrap();
        assert_eq!(plan.base_url.as_deref(), Some("https://hub.example.ts.net"));
        let steps: Vec<Step> = plan.steps.iter().map(|step| step.step).collect();
        assert_eq!(
            steps,
            vec![
                Step::Preflight,
                Step::Tailscale,
                Step::Store,
                Step::Keys,
                Step::Serve,
                Step::Enrolment
            ]
        );
        let text = plan.render();
        assert!(text.contains("tailscale serve --bg http://127.0.0.1:8787"));
        assert!(text.contains("https://hub.example.ts.net"));
    }

    #[test]
    fn a_second_run_keeps_the_store_and_issues_no_token() {
        let dir = std::env::temp_dir().join(format!("aerie-rerun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("aerie.db"), b"").unwrap();
        let answers = Answers {
            data_dir: dir.display().to_string(),
            tailscale: false,
            ..Answers::default()
        };
        let plan = build(&answers, None).unwrap();
        assert!(!plan.needs_password());
        let text = plan.render();
        assert!(text.contains("already holds a store"));
        assert!(!text.contains("store init"));
        assert_eq!(text.matches("run: aerie-hub").count(), 1);
        assert!(text.contains("this run issues none"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_first_run_creates_the_store_and_issues_a_token() {
        let dir = std::env::temp_dir().join(format!("aerie-first-{}", std::process::id()));
        let answers = Answers {
            data_dir: dir.display().to_string(),
            tailscale: false,
            ..Answers::default()
        };
        let plan = build(&answers, None).unwrap();
        assert!(plan.needs_password());
        let text = plan.render();
        assert!(text.contains("store init"));
        assert_eq!(text.matches("run: aerie-hub").count(), 3);
    }

    #[test]
    fn without_tailscale_the_plan_stays_on_loopback() {
        let answers = Answers {
            tailscale: false,
            ..Answers::default()
        };
        let plan = build(&answers, None).unwrap();
        assert!(plan.base_url.is_none());
        assert!(
            !plan
                .steps
                .iter()
                .any(|step| step.step == Step::Tailscale || step.step == Step::Serve)
        );
        let text = plan.render();
        assert!(!text.contains("tailscale serve"));
    }

    #[test]
    fn tailscale_without_a_status_is_refused() {
        let error = build(&Answers::default(), None).err();
        assert!(error.is_some());
    }

    #[test]
    fn a_blocked_node_is_refused() {
        let text = r#"{"BackendState":"NeedsLogin","Self":{"DNSName":""}}"#;
        let blocked = tailscale::parse_status(text).unwrap();
        let error = build(&Answers::default(), Some(&blocked)).err();
        assert!(error.is_some());
        let message = error.map(|e| e.to_string()).unwrap_or_default();
        assert!(message.contains("tailscale is NeedsLogin"));
    }

    #[test]
    fn an_impossible_answer_is_refused() {
        let base = Answers::default();
        for answers in [
            Answers {
                port: 0,
                ..base.clone()
            },
            Answers {
                data_dir: " ".to_owned(),
                ..base.clone()
            },
            Answers {
                owner: " ".to_owned(),
                ..base.clone()
            },
        ] {
            assert!(build(&answers, Some(&ready())).is_err());
        }
    }

    #[test]
    fn a_failed_check_stops_the_plan() {
        let checks = vec![Check {
            name: "port".to_owned(),
            state: State::Fail,
            detail: "in use".to_owned(),
        }];
        let error = require_pass(&checks).err();
        assert!(error.is_some());
        assert!(
            error
                .map(|e| e.to_string())
                .unwrap_or_default()
                .contains("port")
        );
        assert!(require_pass(&[]).is_ok());
    }

    #[test]
    fn the_plan_holds_no_secret_material() {
        // A flag name such as `--password-stdin` is fine. A value is not.
        let plan = build(&Answers::default(), Some(&ready())).unwrap();
        let text = plan.render();
        for pattern in ["tskey-", "secret=", "$argon2", "$pbkdf2"] {
            assert!(
                !text.to_lowercase().contains(pattern),
                "the plan holds {pattern}"
            );
        }
        let hex_runs: Vec<&str> = text
            .split(|c: char| !c.is_ascii_hexdigit())
            .filter(|run| run.len() >= 32)
            .collect();
        assert!(hex_runs.is_empty(), "the plan holds a long hex value");
    }

    fn agent_answers(dir: &std::path::Path) -> AgentAnswers {
        AgentAnswers {
            hub_url: "wss://hub.example.ts.net/agent".to_owned(),
            data_dir: dir.display().to_string(),
            allowed_roots: vec!["/srv/app".to_owned()],
            mode: AgentMode::Hardened,
            repair: false,
        }
    }

    #[test]
    fn the_hardened_agent_plan_writes_a_group_readable_config() {
        let dir = tempfile::tempdir().unwrap();
        let plan = build_agent(&agent_answers(dir.path())).unwrap();
        let write = plan
            .steps
            .iter()
            .flat_map(|step| &step.actions)
            .find_map(|action| match action {
                Action::WriteFile {
                    path,
                    mode,
                    contents,
                    owner,
                } => Some((path, mode, contents, owner)),
                _ => None,
            })
            .unwrap();
        assert_eq!(*write.1, 0o640);
        assert_eq!(write.3.as_deref(), Some("aerie"));
        assert!(write.0.ends_with(AGENT_CONFIG_FILE));
        let value: serde_json::Value = serde_json::from_str(write.2).unwrap();
        assert_eq!(value["hub_url"], "wss://hub.example.ts.net/agent");
        assert_eq!(value["mode"], "hardened");
        assert_eq!(value["egress"], "netns");
        assert_eq!(value["allowed_roots"][0], "/srv/app");
        assert!(plan.needs_token());
        assert!(!plan.needs_password());
        assert!(plan.render().contains("--token-stdin"));
    }

    #[test]
    fn the_standard_agent_plan_keeps_the_config_private() {
        let dir = tempfile::tempdir().unwrap();
        let answers = AgentAnswers {
            mode: AgentMode::Standard,
            ..agent_answers(dir.path())
        };
        let plan = build_agent(&answers).unwrap();
        let write = plan
            .steps
            .iter()
            .flat_map(|step| &step.actions)
            .find_map(|action| match action {
                Action::WriteFile { mode, owner, .. } => Some((mode, owner)),
                _ => None,
            })
            .unwrap();
        assert_eq!(*write.0, 0o600);
        assert!(write.1.is_none());
        assert!(!plan.steps.iter().any(|step| step.step == Step::ServiceUser));
        assert!(!plan.render().contains("useradd"));
    }

    #[test]
    fn the_hardened_hub_plan_creates_the_service_user() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data").display().to_string();
        let answers = Answers {
            data_dir: data_dir.clone(),
            mode: AgentMode::Hardened,
            tailscale: false,
            ..Answers::default()
        };
        let plan = build_with(&answers, None, &ServiceAccount::default()).unwrap();
        let text = plan.render();
        assert!(text.contains("groupadd --system aerie"));
        assert!(text.contains("useradd --system --gid aerie"));
        assert!(text.contains(&format!("--home-dir {data_dir}")));
        assert!(text.contains(&format!("chown aerie:aerie {data_dir}")));
        assert!(text.contains(&format!("chmod 750 {data_dir}")));
        let steps: Vec<Step> = plan.steps.iter().map(|step| step.step).collect();
        let user = steps.iter().position(|step| *step == Step::ServiceUser);
        let store = steps.iter().position(|step| *step == Step::Store);
        assert!(user < store, "the service user comes before the store");
    }

    #[test]
    fn the_standard_hub_plan_creates_no_service_user() {
        let dir = tempfile::tempdir().unwrap();
        let answers = Answers {
            data_dir: dir.path().join("data").display().to_string(),
            tailscale: false,
            ..Answers::default()
        };
        let plan = build_with(&answers, None, &ServiceAccount::default()).unwrap();
        let text = plan.render();
        assert!(!text.contains("useradd"));
        assert!(!text.contains("groupadd"));
        assert!(!text.contains("chown"));
        assert!(!plan.steps.iter().any(|step| step.step == Step::ServiceUser));
    }

    fn facts(hardened: bool, root: bool) -> RunFacts {
        RunFacts { hardened, root }
    }

    #[test]
    fn a_hardened_root_plan_runs_the_store_as_the_service_user() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data").display().to_string();
        let answers = Answers {
            data_dir: data_dir.clone(),
            mode: AgentMode::Hardened,
            tailscale: false,
            ..Answers::default()
        };
        let plan = build_with_facts(
            &answers,
            None,
            &ServiceAccount::default(),
            facts(true, true),
        )
        .unwrap();
        let text = plan.render();
        for command in ["store init", "key status", "machine token"] {
            assert!(
                text.contains(&format!(
                    "run: sudo -u aerie -H -- aerie-hub --data-dir {data_dir} {command}"
                )),
                "the plan does not wrap `{command}`"
            );
        }
        assert!(text.contains(&format!("run: chown -R aerie:aerie {data_dir}")));
        assert!(text.contains("run as aerie"));
    }

    #[test]
    fn a_standard_root_plan_runs_no_command_as_the_service_user() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data").display().to_string();
        let answers = Answers {
            data_dir: data_dir.clone(),
            mode: AgentMode::Standard,
            tailscale: false,
            ..Answers::default()
        };
        let plan = build_with_facts(
            &answers,
            None,
            &ServiceAccount::default(),
            facts(false, true),
        )
        .unwrap();
        let text = plan.render();
        assert!(!text.contains("sudo"));
        assert!(!text.contains(&format!("chown -R aerie:aerie {data_dir}")));
        assert!(text.contains(&format!("run: aerie-hub --data-dir {data_dir} store init")));
    }

    #[test]
    fn as_service_user_keeps_the_argv_when_it_does_not_wrap() {
        let argv = vec![
            "aerie-hub".to_owned(),
            "--data-dir".to_owned(),
            "/var/lib/aerie".to_owned(),
        ];
        assert_eq!(as_service_user(argv.clone(), facts(true, false)), argv);
        assert_eq!(as_service_user(argv.clone(), facts(false, true)), argv);
        let wrapped = as_service_user(argv.clone(), facts(true, true));
        assert_eq!(
            wrapped[..5],
            [
                "sudo".to_owned(),
                "-u".to_owned(),
                "aerie".to_owned(),
                "-H".to_owned(),
                "--".to_owned()
            ]
        );
        assert_eq!(&wrapped[5..], argv.as_slice());
    }

    #[test]
    fn a_second_run_notes_an_existing_service_user() {
        let answers = Answers {
            mode: AgentMode::Hardened,
            tailscale: false,
            ..Answers::default()
        };
        let account = ServiceAccount {
            group: true,
            user: true,
        };
        let plan = build_with(&answers, None, &account).unwrap();
        let text = plan.render();
        assert!(!text.contains("useradd"));
        assert!(!text.contains("groupadd"));
        assert!(text.contains("the group aerie exists"));
        assert!(text.contains("the user aerie exists"));
    }

    #[test]
    fn the_account_check_reads_a_fake_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("passwd");
        std::fs::write(
            &file,
            "root:x:0:0:root:/root:/bin/sh\naerie:x:999:999::/var/lib/aerie:/sbin/nologin\n",
        )
        .unwrap();
        assert!(account_exists(&file, "aerie"));
        assert!(!account_exists(&file, "other"));
        assert!(!account_exists(&dir.path().join("absent"), "aerie"));
    }

    #[test]
    fn the_agent_plan_refuses_to_replace_a_config_without_repair() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(AGENT_CONFIG_FILE), b"{}").unwrap();
        let answers = agent_answers(dir.path());
        let error = build_agent(&answers).unwrap_err();
        assert!(error.message().contains("--repair"));
        let repair = AgentAnswers {
            repair: true,
            ..answers
        };
        let plan = build_agent(&repair).unwrap();
        assert!(plan.render().contains("--repair was given"));
    }

    #[test]
    fn the_agent_plan_refuses_an_insecure_hub_url() {
        let dir = tempfile::tempdir().unwrap();
        let answers = AgentAnswers {
            hub_url: "ws://hub.example.com/agent".to_owned(),
            ..agent_answers(dir.path())
        };
        assert!(build_agent(&answers).is_err());
    }

    #[test]
    fn the_uninstall_plan_keeps_the_data_directory_without_purge_data() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().display().to_string();
        let answers = UninstallAnswers {
            data_dir: data_dir.clone(),
            purge: true,
            purge_data: false,
            unit_dir: data_dir.clone(),
            binary_dir: data_dir.clone(),
        };
        let plan = build_uninstall(&answers).unwrap();
        let removes_data = plan
            .steps
            .iter()
            .flat_map(|step| &step.actions)
            .any(|action| matches!(action, Action::RemoveDir { path } if *path == data_dir));
        assert!(!removes_data);
        assert!(plan.render().contains("master key"));

        let purged = UninstallAnswers {
            purge_data: true,
            ..answers
        };
        let plan = build_uninstall(&purged).unwrap();
        let removes_data = plan
            .steps
            .iter()
            .flat_map(|step| &step.actions)
            .any(|action| matches!(action, Action::RemoveDir { path } if *path == data_dir));
        assert!(removes_data);
    }

    #[test]
    fn the_uninstall_plan_removes_the_units_only_with_purge() {
        let dir = tempfile::tempdir().unwrap();
        for unit in UNIT_FILES {
            std::fs::write(dir.path().join(unit), b"").unwrap();
        }
        let answers = UninstallAnswers {
            data_dir: dir.path().display().to_string(),
            purge: false,
            purge_data: false,
            unit_dir: dir.path().display().to_string(),
            binary_dir: dir.path().display().to_string(),
        };
        let plan = build_uninstall(&answers).unwrap();
        let text = plan.render();
        assert!(text.contains("systemctl stop aerie-hub.service"));
        assert!(
            !plan
                .steps
                .iter()
                .flat_map(|step| &step.actions)
                .any(|action| matches!(action, Action::RemoveFile { .. }))
        );
        assert!(text.contains("add --purge"));
    }

    #[test]
    fn the_repair_plan_keeps_the_store_and_issues_no_token() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("aerie.db"), b"").unwrap();
        let plan = build_repair(&RepairAnswers {
            data_dir: dir.path().display().to_string(),
            unit_dir: None,
            mode: AgentMode::Standard,
        })
        .unwrap();
        assert!(!plan.needs_password());
        assert!(!plan.needs_token());
        let text = plan.render();
        assert!(text.contains("doctor"));
        assert!(!text.contains("store init"));
        assert_eq!(text.matches("run: aerie-hub").count(), 1);
    }

    #[test]
    fn the_repair_plan_refuses_a_missing_store() {
        let dir = tempfile::tempdir().unwrap();
        let error = build_repair(&RepairAnswers {
            data_dir: dir.path().display().to_string(),
            unit_dir: None,
            mode: AgentMode::Standard,
        })
        .unwrap_err();
        assert!(error.message().contains("run the install first"));
    }

    #[test]
    fn the_repair_plan_reinstalls_the_units_when_the_package_has_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("aerie.db"), b"").unwrap();
        for unit in UNIT_FILES {
            std::fs::write(dir.path().join(unit), b"").unwrap();
        }
        let plan = build_repair(&RepairAnswers {
            data_dir: dir.path().display().to_string(),
            unit_dir: Some(dir.path().display().to_string()),
            mode: AgentMode::Standard,
        })
        .unwrap();
        let text = plan.render();
        assert!(text.contains("install -m 0644"));
        assert!(text.contains(SYSTEMD_UNIT_DIR));
        assert!(text.contains("systemctl daemon-reload"));
    }
}
