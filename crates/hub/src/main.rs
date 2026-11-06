//! The Aerie hub command line.
//!
//! Phase 0 holds the storage commands: create the owner, show the state, and
//! verify the audit chain. The network server lands in Phase 1.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

mod admin;
mod admin_api;
mod api;
mod ask;
mod audit_export;
mod aws;
mod azure;
mod bitwarden;
mod broker;
mod caldav;
mod captures;
mod cli;
mod cron;
mod escalation;
mod federation;
mod gcp;
mod git_host;
mod holdout;
mod hooks;
mod http;
mod hub_lease;
mod imap;
mod inject;
mod keepass;
mod notify;
mod notify_rules;
mod onepassword;
mod planner;
mod poll;
mod prompt;
mod provider;
mod scheduler;
mod secret_leases;
mod secret_provider;
mod secrets;
mod session;
mod setup;
mod smtp;
mod tasks;
mod tls;
mod transport;
mod vault;
mod whatif;

use std::process::ExitCode;

use clap::Parser;

/// The stack the command gets, in bytes.
///
/// Windows reserves 1 MB for the main thread, and the clap command tree for this
/// binary does not fit in that in a debug build: `--version` overflows before a
/// subcommand runs. The parser and the command therefore run on a thread whose
/// stack is stated here, rather than on one the platform happens to give it.
const COMMAND_STACK: usize = 16 * 1024 * 1024;

fn main() -> ExitCode {
    let thread = match std::thread::Builder::new()
        .name("aerie-hub".to_owned())
        .stack_size(COMMAND_STACK)
        .spawn(run)
    {
        Ok(thread) => thread,
        Err(error) => {
            eprintln!("aerie-hub: cannot start the command thread: {error}");
            return ExitCode::FAILURE;
        }
    };
    // A panic in the command prints its own message through the panic hook; the
    // join only has to turn it into a failed exit code.
    thread.join().unwrap_or(ExitCode::FAILURE)
}

fn run() -> ExitCode {
    // Logs go to standard error, so standard output holds data only: a token,
    // a secret, or a challenge that a caller pipes into another command.
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match cli::Cli::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "command failed");
            ExitCode::FAILURE
        }
    }
}
