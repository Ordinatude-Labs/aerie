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
    /// The exact actions, in order. Each one is a command line or a file change.
    pub actions: Vec<String>,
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
    /// Renders the plan for `--dry-run`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (index, step) in self.steps.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", index + 1, step.step.title()));
            for action in &step.actions {
                out.push_str(&format!("   - {action}\n"));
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
            format!("verify the data directory {} is 0700", answers.data_dir),
            format!("verify port {} is free on loopback", answers.port),
            "verify the master key method before any secret is written".to_owned(),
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
            actions.push("run `tailscale up` and complete the login".to_owned());
        }
        actions.push(format!(
            "tailscale {}",
            tailscale::serve_args(answers.port).join(" ")
        ));
        actions.push("verify the HTTPS endpoint answers with the node certificate".to_owned());
        actions.push("refuse to continue if Funnel is enabled".to_owned());
        steps.push(PlannedStep {
            step: Step::Tailscale,
            actions,
        });
    }

    steps.push(PlannedStep {
        step: Step::Store,
        actions: vec![
            format!("create {} with mode 0700", answers.data_dir),
            format!(
                "aerie-hub --data-dir {} store init --password-stdin",
                answers.data_dir
            ),
            format!("register the owner {}", answers.owner),
        ],
    });
    steps.push(PlannedStep {
        step: Step::Keys,
        actions: vec![
            "create the master key with the chosen method".to_owned(),
            "print the recovery key once, for the operator to store offline".to_owned(),
            format!("aerie-hub --data-dir {} key status", answers.data_dir),
        ],
    });
    if answers.tailscale {
        steps.push(PlannedStep {
            step: Step::Serve,
            actions: vec![
                format!("bind the hub to 127.0.0.1:{}", answers.port),
                "leave the tailnet to terminate TLS".to_owned(),
            ],
        });
    }
    steps.push(PlannedStep {
        step: Step::Enrolment,
        actions: vec![format!(
            "aerie-hub --data-dir {} machine token --lifetime 3600",
            answers.data_dir
        )],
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
