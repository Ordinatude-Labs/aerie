//! The doctor report.
//!
//! A doctor run answers one question: what is wrong right now. It never changes
//! anything, it never needs a secret, and it never waits for the network unless a
//! check says so.
//!
//! The report is a list of checks with a state, a one-line detail, and a fix when
//! the state is not `pass`. The exit code is the contract: zero when nothing
//! failed, one when something did. A warning does not fail a run, because a
//! warning is a decision the operator may already have made.

use serde::{Deserialize, Serialize};

use crate::preflight::{Check, State};

/// One check with the fix for a failure.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    /// The check.
    pub check: Check,
    /// What to do about it. Empty when the check passed.
    pub fix: String,
}

impl Finding {
    /// Records a passing check.
    #[must_use]
    pub fn pass(name: &str, detail: &str) -> Self {
        Self::new(name, State::Pass, detail, "")
    }

    /// Records a warning.
    #[must_use]
    pub fn warn(name: &str, detail: &str, fix: &str) -> Self {
        Self::new(name, State::Warn, detail, fix)
    }

    /// Records a failure.
    #[must_use]
    pub fn fail(name: &str, detail: &str, fix: &str) -> Self {
        Self::new(name, State::Fail, detail, fix)
    }

    fn new(name: &str, state: State, detail: &str, fix: &str) -> Self {
        Self {
            check: Check {
                name: name.to_owned(),
                state,
                detail: detail.to_owned(),
            },
            fix: fix.to_owned(),
        }
    }
}

/// The whole run.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// The findings, in the order the checks ran.
    pub findings: Vec<Finding>,
}

/// Counts one thing without a second thing, because "1 checks" reads wrong.
fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

impl Report {
    /// Creates an empty report.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a finding.
    pub fn push(&mut self, finding: Finding) {
        self.findings.push(finding);
    }

    /// Returns true when a check failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.check.state == State::Fail)
    }

    /// Returns the number of failures.
    #[must_use]
    pub fn failures(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.check.state == State::Fail)
            .count()
    }

    /// Returns the number of warnings.
    #[must_use]
    pub fn warnings(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.check.state == State::Warn)
            .count()
    }

    /// Renders the report for a terminal.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for finding in &self.findings {
            out.push_str(&format!(
                "{:<20} {:<5} {}\n",
                finding.check.name,
                finding.check.state.as_str(),
                finding.check.detail
            ));
            if !finding.fix.is_empty() {
                out.push_str(&format!("{:<20}       fix: {}\n", "", finding.fix));
            }
        }
        out.push_str(&format!(
            "\n{}, {} failed, {} warned\n",
            plural(self.findings.len(), "check"),
            self.failures(),
            self.warnings()
        ));
        out
    }

    /// Renders the report as JSON, for a script.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Internal`] when serialization fails,
    /// which cannot happen for this type.
    pub fn to_json(&self) -> aerie_core::Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| aerie_core::AerieError::Internal(format!("encode the report: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_passing_report_does_not_fail() {
        let mut report = Report::new();
        report.push(Finding::pass("store", "opened"));
        assert!(!report.failed());
        assert_eq!(report.failures(), 0);
        assert!(!report.render().contains("3 checks"));
        assert!(report.render().contains("1 check, 0 failed, 0 warned"));
    }

    #[test]
    fn a_warning_is_not_a_failure() {
        let mut report = Report::new();
        report.push(Finding::warn("tailscale", "no certificate", "enable HTTPS"));
        assert!(!report.failed());
        assert_eq!(report.warnings(), 1);
    }

    #[test]
    fn a_failure_fails_the_run() {
        let mut report = Report::new();
        report.push(Finding::fail("data-directory", "mode 0755", "chmod 700"));
        assert!(report.failed());
        assert_eq!(report.failures(), 1);
        assert!(report.render().contains("fix: chmod 700"));
    }

    #[test]
    fn the_json_form_round_trips() {
        let mut report = Report::new();
        report.push(Finding::fail("a", "b", "c"));
        let text = report.to_json().unwrap();
        let back: Report = serde_json::from_str(&text).unwrap();
        assert_eq!(back, report);
    }
}
