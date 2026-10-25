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
    let ctx = ClassifyContext {
        allowed_roots: &[],
    };
    let argv: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    let from_argv = classify_argv(&argv, &ctx);
    let from_shell = classify_shell(text, &ctx);

    // A shell string with an operator is never R0.
    if text.contains(';') && from_shell.risk() < RiskClass::R2 {
        panic!("a composite shell string was classified below R2: {text}");
    }

    // Every result names a class or a reason.
    match (&from_argv, &from_shell) {
        (Classified::Class(_), Classified::Class(_)) => {}
        (Classified::HardDeny(reason), _) | (_, Classified::HardDeny(reason)) => {
            assert!(!reason.is_empty());
        }
    }
});
