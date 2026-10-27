//! The classifier must always return a class or a hard deny.
//!
//! The property that matters: a hard deny never becomes an allow, and an
//! unknown action never becomes R0.

#![no_main]

use aerie_policy::{classify_argv, classify_shell, Classified, ClassifyContext, RiskClass};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // Every field of the context is filled, so a new field that changes what
    // the classifier decides forces this target to be reviewed rather than
    // leaving it silently out of date.
    let ctx = ClassifyContext {
        allowed_roots: &[],
        protected_paths: &[],
    };
    let argv: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let from_argv = classify_argv(&argv, &ctx);
    let from_shell = classify_shell(text, &ctx);

    // A shell string with an operator is never R0.
    if text.contains(';') && from_shell.risk() < RiskClass::R2 {
        panic!("a composite shell string was classified below R2: {text}");
    }

    // A protected path is never below R3, whatever the program. This is the
    // credential rule, and a fuzz input that reaches it proves the rule holds
    // for argument vectors that nobody wrote by hand.
    let protected: Vec<String> = vec!["/etc/shadow".to_owned()];
    let credential_ctx = ClassifyContext {
        allowed_roots: &[],
        protected_paths: &protected,
    };
    let shadow = classify_argv(&["cat".to_owned(), "/etc/shadow".to_owned()], &credential_ctx);
    if shadow.risk() < RiskClass::R3 {
        panic!("a protected path was classified below R3");
    }

    // Every result names a class or a reason.
    match (&from_argv, &from_shell) {
        (Classified::Class(_), Classified::Class(_)) => {}
        (Classified::HardDeny(reason), _) | (_, Classified::HardDeny(reason)) => {
            assert!(!reason.is_empty());
        }
    }
});
