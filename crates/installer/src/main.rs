//! The Aerie installer command line.
//!
//! This build inspects the host and prints the plan it would follow. Applying
//! the plan needs the interactive walkthrough and the privileged steps, which
//! land in the next slice; `--apply` says so instead of doing half of it.
//!
//! The installer never takes a secret on the command line. A password is read
//! from standard input, and a Tailscale auth key is read by `tailscale` from a
//! file.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use std::process::ExitCode;

use aerie_core::AerieError;
use aerie_installer::plan::{self, Answers};
use aerie_installer::preflight;
use clap::Parser;

/// The installer command line.
#[derive(Debug, Parser)]
#[command(
    name = "aerie-install",
    version,
    about = "Install and check an Aerie hub"
)]
struct Cli {
    /// The data directory.
    #[arg(long, default_value = "/var/lib/aerie")]
    data_dir: String,
    /// The loopback port for the hub.
    #[arg(long, default_value_t = 8787)]
    port: u16,
    /// Do not use Tailscale. The hub stays on loopback.
    #[arg(long)]
    no_tailscale: bool,
    /// The owner name for the first account.
    #[arg(long, default_value = "owner")]
    owner: String,
    /// Print the plan and change nothing.
    #[arg(long)]
    dry_run: bool,
    /// Ask nothing. Every answer comes from a flag or a default.
    #[arg(long)]
    non_interactive: bool,
    /// Apply the plan. Not available in this build.
    #[arg(long)]
    apply: bool,
}

impl Cli {
    fn answers(&self) -> Answers {
        Answers {
            data_dir: self.data_dir.clone(),
            port: self.port,
            tailscale: !self.no_tailscale,
            owner: self.owner.clone(),
            non_interactive: self.non_interactive,
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "installer stopped");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> aerie_core::Result<()> {
    let answers = cli.answers();

    let checks = preflight::run(std::path::Path::new(&answers.data_dir), answers.port)?;
    for check in &checks {
        println!(
            "{:<16} {:<5} {}",
            check.name,
            check.state.as_str(),
            check.detail
        );
    }
    plan::require_pass(&checks)?;

    let readiness = if answers.tailscale {
        Some(aerie_installer::tailscale::detect()?)
    } else {
        None
    };
    let plan = plan::build(&answers, readiness.as_ref())?;

    println!();
    println!("{}", plan.render());

    if cli.apply {
        return Err(AerieError::Config(
            "applying the plan needs the interactive walkthrough, which is not in this build; run with --dry-run to read the plan"
                .to_owned(),
        ));
    }
    if !cli.dry_run {
        println!(
            "Nothing was changed. Re-run with --dry-run to keep it that way, or read the plan above."
        );
    }
    Ok(())
}
