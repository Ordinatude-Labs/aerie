//! The Aerie installer command line.
//!
//! The installer asks the questions when a terminal is present, turns the
//! answers into a plan, and prints the plan. `--dry-run` stops there.
//! `--apply --yes` runs the same list.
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
use aerie_installer::apply;
use aerie_installer::plan::{self, Answers};
use aerie_installer::preflight;
use clap::{Parser, Subcommand};

/// The installer command line.
#[derive(Debug, Subcommand)]
enum Action {
    /// Check a downloaded artefact against a checksum file.
    Verify {
        /// The file to check.
        file: std::path::PathBuf,
        /// The checksum file, in the `sha256sum` form.
        #[arg(long, default_value = "SHA256SUMS")]
        sums: std::path::PathBuf,
    },
}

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
    /// Ask on the terminal even when the answers are on the command line.
    #[arg(long)]
    interactive: bool,
    /// Run the plan. Needs --yes.
    #[arg(long)]
    apply: bool,
    /// Confirm that the plan may change the host.
    #[arg(long)]
    yes: bool,
    /// Read the owner password from this file. It must not be readable by
    /// another user.
    #[arg(long)]
    password_file: Option<std::path::PathBuf>,
    /// The hub binary that the store steps run.
    #[arg(long, default_value = "aerie-hub")]
    hub_binary: std::path::PathBuf,
    /// A subcommand that changes nothing on the host.
    #[command(subcommand)]
    action: Option<Action>,
}

impl Cli {
    /// Returns true when the installer asks questions.
    ///
    /// The default is a question when a terminal exists, because a person who
    /// typed the command wants the walkthrough. A flag, a service, or a pipe
    /// answers nothing.
    fn asks(&self) -> bool {
        if self.non_interactive {
            return false;
        }
        self.interactive || aerie_installer::prompt::Prompter::is_available()
    }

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
    if let Some(Action::Verify { file, sums }) = &cli.action {
        let verified = aerie_installer::verify::verify(file, sums)?;
        println!("{} matches {}", verified.path.display(), verified.expected);
        return Ok(());
    }
    let mut answers = cli.answers();
    let mut prompter = if cli.asks() {
        Some(aerie_installer::prompt::Prompter::open()?)
    } else {
        None
    };

    if let Some(prompter) = &mut prompter {
        println!("Aerie hub installation. Press Enter to keep the value in brackets.");
        answers.data_dir = prompter.ask("Data directory", &answers.data_dir)?;
        answers.port = prompter.ask_port("Loopback port", answers.port)?;
        answers.tailscale = prompter.ask_yes_no(
            "Publish over Tailscale on this host? Answer no to stay on loopback",
            answers.tailscale,
        )?;
        answers.owner = prompter.ask("Owner name", &answers.owner)?;
        answers.non_interactive = false;
        println!();
    }

    let checks = preflight::run_with(
        std::path::Path::new(&answers.data_dir),
        answers.port,
        answers.tailscale,
    )?;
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

    if !cli.apply {
        println!();
        println!("Nothing was changed. Add --apply --yes to run this plan.");
        return Ok(());
    }
    if !cli.yes {
        let agreed = match &mut prompter {
            Some(prompter) => prompter.ask_yes_no("Apply this plan to this host?", false)?,
            None => false,
        };
        if !agreed {
            return Err(AerieError::Config(
                "read the plan above, then add --yes to change this host".to_owned(),
            ));
        }
    }

    let password = match plan.needs_password() {
        true => Some(match (&cli.password_file, &mut prompter) {
            (Some(path), _) => apply::password_from_file(path)?,
            (None, Some(prompter)) => prompter.password("Owner password")?,
            (None, None) => apply::password_from_stdin()?,
        }),
        false => None,
    };
    let password = apply::require_password(&plan, password.as_deref())?;
    let input = apply::Input {
        password,
        hub_binary: cli.hub_binary,
    };

    println!();
    println!("Applying the plan.");
    let summary = apply::run(&plan, &input, &mut std::io::stdout())?;
    println!();
    println!(
        "{} actions ran. {} are for you.",
        summary.changed, summary.manual
    );
    if let Some(url) = &plan.base_url {
        println!("The hub will answer at {url}. Start it with `aerie-hub serve`.");
    }
    println!("Run `aerie-hub doctor` for the current state.");
    Ok(())
}
