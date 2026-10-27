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

mod clients;
mod config;
mod doctor;
mod egress;
// The freeze stage of the unknown-failure lane stops a job group with signals,
// so it exists only on Unix. The runner calls it when a cancel carries the
// `unclassified` code; the remaining items are proven by the unit tests.
#[cfg(unix)]
mod freeze;
// The file tool is the only caller of these operations and it lands with the
// transfer work. The unit tests exercise them until then.
#[allow(dead_code)]
mod fsops;
// The file tool is the first caller of the path check, and it lands with the
// transfer work. The unit tests exercise the guard until then.
#[allow(dead_code)]
mod guard;
mod hold;
mod integrity;
mod landlock_sandbox;
mod nft;
mod runner;
mod sandbox;
mod seccomp;
mod switch;
mod transport;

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
    /// Stop this machine: refuse every job, whatever the hub asks. It needs no
    /// hub and no network.
    Panic {
        /// Why the machine is stopping. It is stored and printed by `status`.
        #[arg(long)]
        reason: String,
    },
    /// Undo a `panic`, so the machine takes jobs again.
    Resume,
    /// List the jobs a freeze is holding, or release one of them.
    Hold {
        /// The held-jobs action.
        #[command(subcommand)]
        action: HoldAction,
    },
    /// Report what is wrong right now, without changing anything.
    Doctor {
        /// Print the report as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Explain the decision for one command without running it.
    Explain {
        /// The command and its arguments.
        #[arg(required = true, trailing_var_arg = true)]
        argv: Vec<String>,
    },
    /// Enrol this machine with a one-time token from the hub.
    Enrol {
        /// The hub WebSocket URL.
        #[arg(long)]
        hub: String,
        /// The one-time token. Prefer `--token-stdin`, so it stays out of the process list.
        #[arg(long, conflicts_with = "token_stdin")]
        token: Option<String>,
        /// Read the token from standard input.
        #[arg(long)]
        token_stdin: bool,
    },
    /// Keep a session open to the hub and reconnect forever.
    Connect,
    /// Internal: report whether this process can reach the network.
    ///
    /// The egress probe runs this inside a network namespace. Exit 0 means the
    /// connect failed, which is what isolation looks like.
    #[command(hide = true)]
    EgressProbe,
    /// Internal: apply the sandbox controls and then run the job.
    ///
    /// The runner places this subcommand inside the namespace and `setpriv`
    /// chain. The ruleset and the seccomp filter apply in this process, and the
    /// job replaces it, so the restriction cannot be dropped. Exit code 126
    /// means the ruleset was not applied. Exit code 125 means the filter was
    /// not installed. The job did not run in either case.
    #[command(hide = true)]
    SandboxExec {
        /// A path that the job may read and execute.
        #[arg(long, value_name = "PATH")]
        read: Vec<std::path::PathBuf>,
        /// A path that the job may read and write.
        #[arg(long, value_name = "PATH")]
        write: Vec<std::path::PathBuf>,
        /// Install the seccomp filter after the ruleset.
        #[arg(long)]
        seccomp: bool,
        /// Install a filter with no rule and exit, to prove that this kernel
        /// accepts one.
        #[arg(long)]
        probe: bool,
        /// The command and its arguments.
        #[arg(trailing_var_arg = true, required_unless_present = "probe")]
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
    // rustls has no default provider until one is installed, and a `wss://`
    // hub URL without one aborts the process. Install it once, before anything
    // can dial. A provider that is already installed is not an error.
    let _ = rustls::crypto::ring::default_provider().install_default();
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
        Command::Doctor { json } => agent_doctor(cli.config.as_deref(), json),
        Command::Panic { reason } => agent_panic(cli.config.as_deref(), &reason),
        Command::Resume => agent_resume(cli.config.as_deref()),
        Command::Hold { action } => agent_hold(cli.config.as_deref(), action),
        Command::Explain { argv } => doctor::explain(cli.config.as_deref(), &argv),
        Command::Run { timeout, argv } => run_job(cli.config.as_deref(), &argv, timeout),
        Command::Enrol {
            hub,
            token,
            token_stdin,
        } => enrol(cli.config.as_deref(), &hub, token, token_stdin),
        Command::Connect => connect(cli.config.as_deref()),
        Command::EgressProbe => egress_probe(),
        Command::SandboxExec {
            read,
            write,
            seccomp,
            probe,
            argv,
        } => {
            if probe {
                // The probe runs in a child that exits, so the agent keeps its
                // own system calls.
                return match crate::seccomp::probe() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("aerie-agent sandbox-exec: {error}");
                        ExitCode::from(crate::seccomp::EXIT_FILTER_FAILED)
                    }
                };
            }
            match landlock_sandbox::run(&read, &write, seccomp, &argv) {
                Ok(()) => Ok(()),
                Err(landlock_sandbox::SandboxError::Ruleset(message)) => {
                    // Keep the failure closed: the job did not run, and the runner
                    // can tell this exit code from a job failure.
                    eprintln!("aerie-agent sandbox-exec: {message}");
                    return ExitCode::from(landlock_sandbox::EXIT_RULESET_FAILED);
                }
                Err(landlock_sandbox::SandboxError::Seccomp(message)) => {
                    // The caller asked for the filter, so a filter that does not
                    // install stops the job instead of running it without one.
                    eprintln!("aerie-agent sandbox-exec: {message}");
                    return ExitCode::from(crate::seccomp::EXIT_FILTER_FAILED);
                }
                Err(error) => Err(AerieError::Internal(error.to_string())),
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "command failed");
            ExitCode::FAILURE
        }
    }
}

/// Stops the machine, and cancels what it is running when it can reach a hub.
fn agent_panic(config_path: Option<&std::path::Path>, reason: &str) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    let data_dir = data_dir(&config)?;
    switch::engage(&data_dir, reason)?;
    tracing::warn!(path = %switch::path(&data_dir).display(), "the local kill switch is engaged");
    Ok(())
}

fn agent_resume(config_path: Option<&std::path::Path>) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    let data_dir = data_dir(&config)?;
    if switch::release(&data_dir)? {
        tracing::warn!("the local kill switch is released");
    } else {
        tracing::info!("the local kill switch was not engaged");
    }
    Ok(())
}

/// Prints the doctor report and sets the exit code from it.
/// Lists the held jobs, or releases one so the runner kills its group.
///
/// A hold keeps a frozen process group alive after an unknown-failure stop, so
/// triage can read its state. Nothing releases a hold on a deadline: the owner
/// does, which is why this command exists.
fn agent_hold(config_path: Option<&std::path::Path>, action: HoldAction) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    let data_dir = data_dir(&config)?;
    match action {
        HoldAction::List => {
            let held = hold::list(&data_dir)?;
            if held.is_empty() {
                tracing::info!("no job is held");
                return Ok(());
            }
            for job in &held {
                println!(
                    "{}\t{}\t{}",
                    job.job_id,
                    if job.released { "released" } else { "held" },
                    job.summary
                );
            }
            Ok(())
        }
        HoldAction::Release { job_id } => {
            hold::release(&data_dir, &job_id)?;
            tracing::warn!(job_id = %job_id, "the held job is released; the runner kills its group");
            Ok(())
        }
    }
}

/// The actions of `aerie-agent hold`.
#[derive(Debug, Subcommand)]
enum HoldAction {
    /// List the jobs that a freeze is holding.
    List,
    /// Release one held job, so the runner kills its group.
    Release {
        /// The job identifier, as `hold list` prints it.
        #[arg(long)]
        job_id: String,
    },
}

fn agent_doctor(config_path: Option<&std::path::Path>, as_json: bool) -> Result<()> {
    let report = doctor::doctor(config_path)?;
    if as_json {
        println!("{}", report.to_json()?);
    } else {
        print!("{}", report.render());
    }
    if report.failed() {
        return Err(AerieError::Internal(format!(
            "the doctor found {} failed; the report is above",
            if report.failures() == 1 {
                "1 check".to_owned()
            } else {
                format!("{} checks", report.failures())
            }
        )));
    }
    Ok(())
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
    runtime()?.block_on(async {
        let store = aerie_store::Store::open(&data_dir.join("aerie.db")).await?;
        let outcome = runner::run(
            &config,
            &bundle,
            &capabilities,
            &store,
            &runner::JobSpec {
                machine_id: &machine_id,
                cwd: None,
                spill_root: &spill_root,
                data_dir: &spill_root,
                argv,
                timeout: std::time::Duration::from_secs(timeout_secs),
                egress: config.egress,
                // A local run has no hub policy, so it keeps the loopback
                // default.
                network_policy: aerie_policy::NetworkPolicy::None,
                allowlist: None,
                job_id: None,
                // A local run has no hub approval, so an R2 or R3 action is
                // refused.
                grant: None,
                sink: None,
                cancel: None,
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

/// Reads a one-time token, never from an argument when the caller can avoid it.
fn read_token(token: Option<String>, from_stdin: bool) -> Result<String> {
    use std::io::Read as _;
    let text = match (token, from_stdin) {
        (Some(token), _) => token,
        (None, true) => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| AerieError::Config(format!("read the token: {e}")))?;
            text
        }
        (None, false) => {
            return Err(AerieError::Config(
                "pass --token or --token-stdin".to_owned(),
            ));
        }
    };
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Err(AerieError::Config("the token is empty".to_owned()));
    }
    Ok(text)
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| AerieError::Internal(format!("runtime: {e}")))
}

fn data_dir(config: &AgentConfig) -> Result<std::path::PathBuf> {
    config
        .data_dir
        .clone()
        .ok_or_else(|| AerieError::Config("the config needs a data directory".to_owned()))
}

/// Enrols this machine and writes the identity file.
fn enrol(
    config_path: Option<&std::path::Path>,
    hub: &str,
    token: Option<String>,
    token_stdin: bool,
) -> Result<()> {
    use crate::config::is_safe_hub_url;
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    if !is_safe_hub_url(hub) {
        return Err(AerieError::Config(format!(
            "the hub URL must use wss:// or a loopback address: {hub}"
        )));
    }
    let token = read_token(token, token_stdin)?;
    let dir = data_dir(&config)?;
    runtime()?.block_on(async {
        let identity = transport::enrol(&config, hub, &token, &dir).await?;
        tracing::info!(machine_id = %identity.machine_id, "identity written");
        Ok(())
    })
}

/// Runs the reconnect loop.
fn connect(config_path: Option<&std::path::Path>) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    let identity = transport::Identity::load(&dir)?;
    let bundle = PolicyBundle::from_json(doctor::DEFAULT_POLICY_BUNDLE)?;
    let spill_root = dir.join("job-output");
    std::fs::create_dir_all(&spill_root)
        .map_err(|e| AerieError::Config(format!("create the output directory: {e}")))?;
    // A terminal that runs an R2 command verifies and spends a signed
    // approval. The agent can verify one only when it shares the key that the
    // hub uses, which is the case when both use one data directory.
    let master_path = dir.join("master.key");
    if master_path.is_file() {
        let master = aerie_store::secret_store::MasterKey::load_or_create(&master_path)?;
        aerie_store::approvals::install_signing_key(aerie_store::approvals::derive_signing_key(
            &master,
        ));
    }
    runtime()?.block_on(async {
        let store = aerie_store::Store::open(&dir.join("aerie.db")).await?;
        transport::connect_forever(&config, &identity, &store, &dir, &bundle).await
    })
}

/// Tries one outbound connection and reports isolation.
///
/// A failure is success here: it means the namespace has no route.
fn egress_probe() -> Result<()> {
    use std::net::{TcpStream, ToSocketAddrs};
    let address = "1.1.1.1:80"
        .to_socket_addrs()
        .map_err(|e| AerieError::Internal(format!("resolve: {e}")))?
        .next()
        .ok_or_else(|| AerieError::Internal("no address".to_owned()))?;
    match TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2)) {
        Ok(_) => Err(AerieError::PolicyDenied(
            "the probe reached the network, so the namespace is not isolated".to_owned(),
        )),
        Err(_) => std::process::exit(0),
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
