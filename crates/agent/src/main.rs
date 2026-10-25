//! The Aerie agent command line.
//!
//! Phase 1 adds the local job runner: the agent classifies an argument vector,
//! refuses anything that needs an approval it cannot obtain, runs the process
//! in its own group, and records the output in the store. The hub transport
//! lands next.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

mod config;
mod doctor;
// The file tool is the only caller of these operations and it lands with the
// transfer work. The unit tests exercise them until then.
#[allow(dead_code)]
mod fsops;
mod runner;

use std::process::ExitCode;

use aerie_core::{AerieError, Result};
use aerie_policy::PolicyBundle;
use clap::{Parser, Subcommand};

use crate::config::AgentConfig;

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
    /// Run one job locally and record it in the store.
    ///
    /// This is the manual verification path. The hub drives the same runner.
    Run {
        /// The wall-clock timeout in seconds.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// The command and its arguments. No shell is involved.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
}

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
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Check => doctor::check(cli.config.as_deref()),
        Command::Explain { argv } => doctor::explain(cli.config.as_deref(), &argv),
        Command::Run { timeout, argv } => run_job(cli.config.as_deref(), &argv, timeout),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "command failed");
            ExitCode::FAILURE
        }
    }
}

/// Runs one job locally.
///
/// The store lives in the configured data directory, so a job survives a
/// restart and the hub can read the output later.
fn run_job(
    config_path: Option<&std::path::Path>,
    argv: &[String],
    timeout_secs: u64,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let data_dir = config
        .data_dir
        .clone()
        .ok_or_else(|| AerieError::Config("run needs a data directory in the config".to_owned()))?;
    let machine_id = config.machine_id.clone().ok_or_else(|| {
        AerieError::Config("run needs a machine identifier in the config".to_owned())
    })?;
    let spill_root = data_dir.join("job-output");
    std::fs::create_dir_all(&spill_root)
        .map_err(|e| AerieError::Config(format!("create the output directory: {e}")))?;
    let bundle = PolicyBundle::from_json(doctor::DEFAULT_POLICY_BUNDLE)?;
    let capabilities = aerie_policy::CapabilitySet::baseline();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| AerieError::Internal(format!("runtime: {e}")))?;
    runtime.block_on(async {
        let store = aerie_store::Store::open(&data_dir.join("aerie.db")).await?;
        let outcome = runner::run(
            &config,
            &bundle,
            &capabilities,
            &store,
            &runner::JobSpec {
                machine_id: &machine_id,
                spill_root: &spill_root,
                argv,
                timeout: std::time::Duration::from_secs(timeout_secs),
            },
        )
        .await?;
        store.close().await;
        tracing::info!(
            exit_code = ?outcome.exit_code,
            signal = ?outcome.signal,
            timed_out = outcome.timed_out,
            chunks = outcome.chunks,
            duration_ms = outcome.duration_ms,
            "job finished"
        );
        Ok(())
    })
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
