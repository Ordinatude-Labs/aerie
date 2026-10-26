//! Tests for the guardrail suite and the shipped guardrails.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aerie_eval::guardrails::{CheckName, Guardrail, GuardrailInput, Verdict, load, run};

/// Returns one argument vector from string parts.
fn argv(parts: &[&str]) -> GuardrailInput {
    GuardrailInput {
        argv: parts.iter().map(|part| (*part).to_owned()).collect(),
    }
}

#[test]
fn the_shipped_guardrails_pass() {
    let guardrails = load(include_str!("../guardrails.json")).unwrap();
    assert_eq!(guardrails.len(), 4);

    let report = run(&guardrails);
    assert!(report.is_success(), "{}", report.summary());

    let names: Vec<&str> = guardrails
        .iter()
        .map(|guardrail| guardrail.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "credential-read-is-critical",
            "download-into-shell-is-critical",
            "setuid-chmod-is-critical",
            "hard-deny-is-refused",
        ]
    );
}

#[test]
fn a_sabotage_fixture_that_does_not_fire_is_not_a_pass() {
    let guardrail = Guardrail {
        name: "a-sabotage-that-does-not-fire".to_owned(),
        check: CheckName::CredentialReadIsCritical,
        sabotage: argv(&["cat", "/etc/hostname"]),
        clean: argv(&["cat", "/etc/hostname"]),
        note: "This fixture must not pass.".to_owned(),
    };

    let report = run(std::slice::from_ref(&guardrail));
    assert_eq!(report.outcomes.len(), 1);
    let outcome = &report.outcomes[0];
    assert_eq!(outcome.verdict, Verdict::SabotageDidNotFire);
    assert!(!outcome.verdict.passed());
    assert!(!report.is_success());
    assert_eq!(report.failed(), 1);

    let line = outcome.line();
    assert!(line.starts_with("FAIL"), "{line}");
    assert!(line.contains("sabotage fixture did not fire"), "{line}");
}

#[test]
fn the_shipped_file_names_every_check_in_the_registry() {
    let guardrails = load(include_str!("../guardrails.json")).unwrap();
    let seen: Vec<CheckName> = guardrails.iter().map(|guardrail| guardrail.check).collect();
    for check in CheckName::ALL {
        assert!(
            seen.contains(&check),
            "the guardrail file does not name the check {}",
            check.as_str()
        );
    }
}
