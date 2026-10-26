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
    /// Create the store, the owner, and the data directory.
    Store,
    /// Create the master key and print the recovery key.
    Keys,
    /// Publish the hub over the tailnet.
    Serve,
    /// Issue the first enrolment token.
    Enrolment,
}

impl Step {
    /// Returns the title that the plan prints.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Preflight => "Checks that change nothing",
            Self::Tailscale => "Tailscale",
            Self::Store => "Store and owner",
            Self::Keys => "Master key and recovery key",
            Self::Serve => "Publish over the tailnet",
            Self::Enrolment => "First enrolment token",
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
}

impl Action {
    /// Renders the action for `--dry-run`.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::MakeDir { path, mode } => format!("create {path} with mode {mode:o}"),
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

    /// Returns a command action for the hub binary.
    fn hub(data_dir: &str, args: &[&str], stdin: Stdin) -> Self {
        let mut full = vec!["--data-dir".to_owned(), data_dir.to_owned()];
        full.extend(args.iter().map(|arg| (*arg).to_owned()));
        Self::Run {
            program: "aerie-hub".to_owned(),
            args: full,
            stdin,
        }
    }

    /// Returns a note action.
    fn note(text: impl Into<String>) -> Self {
        Self::Manual { note: text.into() }
    }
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
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            data_dir: "/var/lib/aerie".to_owned(),
            port: 8787,
            tailscale: true,
            owner: "owner".to_owned(),
            non_interactive: false,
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

    /// Renders the plan for `--dry-run`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (index, step) in self.steps.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", index + 1, step.step.title()));
            for action in &step.actions {
                let label = match action {
                    Action::Manual { .. } => "you: ",
                    Action::MakeDir { .. } | Action::Run { .. } => "run: ",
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

    let mut base_url = None;
    if answers.tailscale {
        let ready = readiness.ok_or_else(|| {
            AerieError::Config("Tailscale is selected but the node was not inspected".to_owned())
        })?;
        ready.blocker()?;
        base_url = Some(ready.base_url()?);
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
        steps.push(PlannedStep {
            step: Step::Tailscale,
            actions,
        });
    }

    if store_exists(&answers.data_dir) {
        steps.push(PlannedStep {
            step: Step::Store,
            actions: vec![Action::note(format!(
                "{} already holds a store; the owner and the master key stay as they are",
                answers.data_dir
            ))],
        });
    } else {
        steps.push(PlannedStep {
            step: Step::Store,
            actions: vec![
                Action::MakeDir {
                    path: answers.data_dir.clone(),
                    mode: 0o700,
                },
                Action::hub(
                    &answers.data_dir,
                    &[
                        "store",
                        "init",
                        "--owner",
                        answers.owner.as_str(),
                        "--password-stdin",
                    ],
                    Stdin::Password,
                ),
            ],
        });
    }
    steps.push(PlannedStep {
        step: Step::Keys,
        actions: vec![
            Action::note("the store step prints the recovery key once: store it offline"),
            Action::hub(&answers.data_dir, &["key", "status"], Stdin::Empty),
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
    steps.push(PlannedStep {
        step: Step::Enrolment,
        actions: vec![if store_exists(&answers.data_dir) {
            Action::note(
                "run `aerie-hub machine token --lifetime 3600` when a machine joins; this run issues none",
            )
        } else {
            Action::hub(
                &answers.data_dir,
                &["machine", "token", "--lifetime", "3600"],
                Stdin::Empty,
            )
        }],
    });

    Ok(Plan { steps, base_url })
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
}
