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
mod broker;
mod caldav;
mod cli;
mod cron;
mod hooks;
mod hub_lease;
mod imap;
mod inject;
mod notify;
mod notify_rules;
mod planner;
mod poll;
mod prompt;
mod provider;
mod scheduler;
mod secrets;
mod session;
mod smtp;
mod tasks;
mod tls;
mod transport;
mod whatif;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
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
