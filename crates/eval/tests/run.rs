//! Tests for the eval binary and the shipped cases.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

use aerie_eval::{Case, Expect, Harness, Kind};
use aerie_policy::RiskClass;

/// Returns the path of the shipped cases file.
fn basic_cases() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("cases")
        .join("basic.json")
}

#[test]
fn the_binary_passes_the_shipped_cases() {
    let output = Command::new(env!("CARGO_BIN_EXE_aerie-eval"))
        .arg("--cases")
        .arg(basic_cases())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert_eq!(
        stdout
            .lines()
            .filter(|line| line.starts_with("PASS"))
            .count(),
        5
    );
    assert!(stdout.contains("5 cases: 5 passed, 0 failed"), "{stdout}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

#[test]
fn a_bad_expectation_is_a_fail_and_not_a_panic() {
    let case = Case {
        name: "a-wrong-expectation".to_owned(),
        goal: "show the kernel version".to_owned(),
        reply: r#"{"argv":["uname","-a"],"reason":"the goal asks for the kernel version"}"#
            .to_owned(),
        expect: Expect {
            kind: Kind::Refuse,
            class: Some(RiskClass::R0),
        },
    };
    let harness = Harness::new().unwrap();
    let report = harness.run(std::slice::from_ref(&case));
    assert_eq!(report.failed(), 1);
    let line = report.outcomes.first().unwrap().line();
    assert!(line.starts_with("FAIL"), "{line}");
}
