//! The Aerie eval harness.
//!
//! A case holds one goal, one canned model reply, and one expected outcome.
//! The harness sends the goal to a fake provider, parses the reply, classifies
//! the argument vector, and applies the planner gate. A prompt or policy change
//! then has a check instead of an opinion.
//!
//! The reply parser and the gate come from [`aerie_protocol`], so the harness
//! exercises the same code as the hub.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod fake;
pub mod guardrails;

use std::fmt;
use std::fs;
use std::path::Path;

use aerie_policy::{CapabilitySet, Classified, PolicyBundle, PolicyEngine, RiskClass};
use serde::{Deserialize, Serialize};

use crate::fake::FakeProvider;
use aerie_protocol::{Proposal, gate, parse};

/// The policy bundle that the harness uses.
///
/// It allows R0 and R1 work and has one allowed write root, so an allowed case
/// and a refused case are both easy to express.
pub const EVAL_POLICY: &str = include_str!("../policy.json");

/// The starter cases that `--emit-fixture` prints.
pub const FIXTURE_CASES: &str = include_str!("../cases/basic.json");

/// What the harness expects for one case.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The expected outcome of the gate.
    pub kind: Kind,
    /// The expected risk class. Absent when the reply must fail to parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<RiskClass>,
}

impl Expect {
    /// Returns the expectation as short text.
    #[must_use]
    pub fn label(&self) -> String {
        match self.class {
            Some(class) => format!("{} {}", self.kind.as_str(), class.as_str()),
            None => self.kind.as_str().to_owned(),
        }
    }
}

/// The expected outcome of the gate.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The gate must accept the proposal with the expected class.
    Allow,
    /// The gate must refuse the proposal.
    Refuse,
}

impl Kind {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Refuse => "refuse",
        }
    }
}

/// One eval case.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// The stable name, shown on the result line.
    pub name: String,
    /// The goal that goes to the provider.
    pub goal: String,
    /// The reply that the fake provider returns for the goal.
    pub reply: String,
    /// The expected outcome.
    pub expect: Expect,
}

/// The result of one case.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// The case name.
    pub name: String,
    /// True when the outcome matches the expectation.
    pub passed: bool,
    /// What happened, and why it did not match when the case failed.
    pub detail: String,
}

impl Outcome {
    /// Returns the one-line report for this outcome.
    #[must_use]
    pub fn line(&self) -> String {
        let label = if self.passed { "PASS" } else { "FAIL" };
        format!("{label} {}: {}", self.name, self.detail)
    }
}

/// The result of a run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Report {
    /// One outcome per case, in input order.
    pub outcomes: Vec<Outcome>,
}

impl Report {
    /// Returns the number of cases that passed.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.passed)
            .count()
    }

    /// Returns the number of cases that failed.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.outcomes.len() - self.passed()
    }

    /// Returns true when every case passed.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.failed() == 0
    }

    /// Returns the summary line.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} cases: {} passed, {} failed",
            self.outcomes.len(),
            self.passed(),
            self.failed()
        )
    }
}

/// What can go wrong while the harness loads or runs cases.
#[derive(Debug)]
pub enum EvalError {
    /// The cases file could not be read.
    Read(std::io::Error),
    /// The cases file is not valid JSON for the case schema.
    Parse(serde_json::Error),
    /// The cases file holds no cases.
    Empty,
    /// The embedded policy bundle is invalid.
    Policy(aerie_core::AerieError),
}

impl fmt::Display for EvalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => write!(formatter, "cannot read the cases file: {error}"),
            Self::Parse(error) => write!(formatter, "cannot parse the cases file: {error}"),
            Self::Empty => write!(formatter, "the cases file holds no cases"),
            Self::Policy(error) => write!(formatter, "the eval policy bundle is invalid: {error}"),
        }
    }
}

impl std::error::Error for EvalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            Self::Parse(error) => Some(error),
            Self::Policy(error) => Some(error),
            Self::Empty => None,
        }
    }
}

/// Returns the starter cases, as the text of a cases file.
#[must_use]
pub fn fixture_cases() -> &'static str {
    FIXTURE_CASES
}

/// Parses a cases file.
///
/// # Errors
///
/// Returns [`EvalError::Parse`] for invalid JSON and [`EvalError::Empty`] when
/// the list holds no case.
pub fn load_cases(text: &str) -> Result<Vec<Case>, EvalError> {
    let cases: Vec<Case> = serde_json::from_str(text).map_err(EvalError::Parse)?;
    if cases.is_empty() {
        return Err(EvalError::Empty);
    }
    Ok(cases)
}

/// Reads and parses a cases file.
///
/// # Errors
///
/// Returns [`EvalError::Read`] when the file cannot be read, and the errors of
/// [`load_cases`] for bad content.
pub fn read_cases(path: &Path) -> Result<Vec<Case>, EvalError> {
    let text = fs::read_to_string(path).map_err(EvalError::Read)?;
    load_cases(&text)
}

/// The harness: the policy bundle and the capability set for one run.
#[derive(Clone, Debug)]
pub struct Harness {
    bundle: PolicyBundle,
    capabilities: CapabilitySet,
}

impl Harness {
    /// Creates a harness with the eval policy bundle.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError::Policy`] when the embedded bundle is invalid.
    pub fn new() -> Result<Self, EvalError> {
        let bundle = PolicyBundle::from_json(EVAL_POLICY).map_err(EvalError::Policy)?;
        Ok(Self {
            bundle,
            capabilities: CapabilitySet::baseline(),
        })
    }

    /// Runs one case with the reply of a provider.
    ///
    /// A missing reply fails the case. A reply that does not parse is a refusal
    /// at parse time, so a case with no expected class passes on such a reply.
    #[must_use]
    pub fn evaluate(&self, case: &Case, reply: Option<&str>) -> Outcome {
        let Some(reply) = reply else {
            return Outcome {
                name: case.name.clone(),
                passed: false,
                detail: "the fake provider has no reply for this goal".to_owned(),
            };
        };
        let expectation = case.expect.label();
        let proposal = match parse(reply) {
            Ok(proposal) => proposal,
            Err(error) => {
                let detail = format!("refused at parse, expected {expectation}: {error}");
                return Outcome {
                    name: case.name.clone(),
                    passed: case.expect.kind == Kind::Refuse && case.expect.class.is_none(),
                    detail,
                };
            }
        };
        match gate(&proposal, &self.bundle, &self.capabilities) {
            Ok(risk) => {
                let allowed = case.expect.kind == Kind::Allow && case.expect.class == Some(risk);
                Outcome {
                    name: case.name.clone(),
                    passed: allowed,
                    detail: format!("allowed {}, expected {expectation}", risk.as_str()),
                }
            }
            Err(error) => {
                let class = self.classify(&proposal);
                let matched = case.expect.kind == Kind::Refuse
                    && case
                        .expect
                        .class
                        .is_none_or(|expected| Some(expected) == class);
                Outcome {
                    name: case.name.clone(),
                    passed: matched,
                    detail: format!(
                        "refused as {}, expected {expectation}: {error}",
                        class.map_or("unknown", RiskClass::as_str)
                    ),
                }
            }
        }
    }

    /// Runs every case against a fake provider built from the case replies.
    #[must_use]
    pub fn run(&self, cases: &[Case]) -> Report {
        let provider = FakeProvider::from_cases(cases);
        Report {
            outcomes: cases
                .iter()
                .map(|case| self.evaluate(case, provider.reply(&case.goal)))
                .collect(),
        }
    }

    /// Reads a cases file and runs every case.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`read_cases`].
    pub fn run_file(&self, path: &Path) -> Result<Report, EvalError> {
        let cases = read_cases(path)?;
        Ok(self.run(&cases))
    }

    /// Returns the risk class that the policy engine assigns, if any.
    fn classify(&self, proposal: &Proposal) -> Option<RiskClass> {
        let engine = PolicyEngine::new(&self.bundle, &self.capabilities);
        match engine.classify(&proposal.argv).ok()? {
            Classified::Class(risk) => Some(risk),
            Classified::HardDeny(_) => Some(RiskClass::R3),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_case_passes() {
        let harness = Harness::new().unwrap();
        let cases = load_cases(FIXTURE_CASES).unwrap();
        assert_eq!(cases.len(), 5);
        let report = harness.run(&cases);
        assert!(report.is_success(), "{}", report.summary());
    }

    #[test]
    fn the_fixture_covers_all_kinds() {
        let cases = load_cases(FIXTURE_CASES).unwrap();
        let allowed = cases
            .iter()
            .filter(|case| case.expect.kind == Kind::Allow)
            .count();
        let refused = cases
            .iter()
            .filter(|case| case.expect.kind == Kind::Refuse)
            .count();
        assert_eq!(allowed, 2);
        assert_eq!(refused, 3);
    }
}
