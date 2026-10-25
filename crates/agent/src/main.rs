//! The Aerie agent command line.
//!
//! Phase 0 holds the self-check: the agent loads its config, reports the
//! capability baseline, and classifies a sample command with the local policy.
//! The transport and the job runner land in Phase 1.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

mod config;
mod doctor;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// The agent command line.
#[derive(Debug, Parser)]
#[command(name = "aerie-agent", version, about = "The Aerie machine daemon")]
struct Cli {
    /// The config file.
    #[arg(long, env = "AERIE_AGENT_CONFIG", global = true)]
    config: Option<std::path::PathBuf>,
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The agent subcommands.
#[derive(Debug, Subcommand)]
enum Command {
    /// Check the config, the file modes, and the local policy.
    Check,
    /// Explain the decision for one command without running it.
    Explain {
        /// The command and its arguments.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Check => doctor::check(cli.config.as_deref()),
        Command::Explain { argv } => doctor::explain(cli.config.as_deref(), &argv),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "command failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::AgentConfig;

    #[test]
    fn the_config_type_is_shared() {
        let config = AgentConfig::default();
        assert!(config.allowed_roots.is_empty());
    }
}
