//! The `aerie-eval` command line.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aerie_eval::{EvalError, Harness, fixture_cases, guardrails};
use clap::Parser;

/// Runs eval cases against a fake provider.
#[derive(Debug, Parser)]
#[command(
    name = "aerie-eval",
    version,
    about = "Run eval cases against a fake provider"
)]
struct Cli {
    /// The JSON file of cases.
    #[arg(long, conflicts_with_all = ["emit_fixture", "guardrails"])]
    cases: Option<PathBuf>,
    /// Print a starter cases file to standard output.
    #[arg(long, conflicts_with_all = ["cases", "guardrails"])]
    emit_fixture: bool,
    /// The JSON file of guardrails.
    #[arg(long, conflicts_with_all = ["cases", "emit_fixture"])]
    guardrails: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(&Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("aerie-eval: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs one command and returns its exit code.
fn run(cli: &Cli) -> Result<ExitCode, EvalError> {
    if cli.emit_fixture {
        print!("{}", fixture_cases());
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(path) = &cli.guardrails {
        return Ok(run_guardrails(path));
    }
    let Some(path) = &cli.cases else {
        eprintln!(
            "usage: aerie-eval --cases <path>, aerie-eval --guardrails <path>, or aerie-eval --emit-fixture"
        );
        return Ok(ExitCode::FAILURE);
    };
    let harness = Harness::new()?;
    let report = harness.run_file(path)?;
    for outcome in &report.outcomes {
        println!("{}", outcome.line());
    }
    println!("{}", report.summary());
    Ok(if report.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Runs the guardrail suite and returns its exit code.
fn run_guardrails(path: &Path) -> ExitCode {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("aerie-eval: cannot read the guardrail file: {error}");
            return ExitCode::FAILURE;
        }
    };
    let suite = match guardrails::load(&text) {
        Ok(suite) => suite,
        Err(error) => {
            eprintln!("aerie-eval: {error}");
            return ExitCode::FAILURE;
        }
    };
    let report = guardrails::run(&suite);
    for outcome in &report.outcomes {
        println!("{}", outcome.line());
    }
    println!("{}", report.summary());
    if report.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
