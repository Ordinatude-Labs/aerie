//! The `aerie-eval` command line.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use std::path::PathBuf;
use std::process::ExitCode;

use aerie_eval::{EvalError, Harness, fixture_cases};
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
    #[arg(long, conflicts_with = "emit_fixture")]
    cases: Option<PathBuf>,
    /// Print a starter cases file to standard output.
    #[arg(long)]
    emit_fixture: bool,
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
    let Some(path) = &cli.cases else {
        eprintln!("usage: aerie-eval --cases <path>, or aerie-eval --emit-fixture");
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
