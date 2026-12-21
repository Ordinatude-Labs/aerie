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

mod audio;
mod capture;
mod capture_state;
mod clients;
mod clipboard;
mod config;
mod consent;
mod container;
mod daemon;
mod doctor;
mod egress;
mod portal;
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
mod input;
mod integrity;
mod landlock_sandbox;
mod nft;
#[cfg(unix)]
mod persist;
#[cfg(unix)]
mod persist_approval;
mod pinned;
mod redact_value;
mod rfb;
mod runner;
mod sandbox;
mod seccomp;
mod switch;
mod transport;
mod video;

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
    /// Keep a copy of a persistence file and put it back when it changes.
    ///
    /// The paths come from `persist.paths` in the agent config. The check runs
    /// after every job and on demand, so the revert happens at the next job or
    /// the next `persist check`, and not on a watch.
    Persist {
        /// The persistence action.
        #[command(subcommand)]
        action: PersistAction,
    },
    /// Report what is wrong right now, without changing anything.
    Doctor {
        /// Print the report as JSON, for a script.
        #[arg(long)]
        json: bool,
    },
    /// Report, start, or stop a desktop session.
    ///
    /// With no flag it starts nothing and says which runtime, image, and display
    /// a start would use. The desktop is off unless the operator names an image.
    Desktop {
        /// Print the plan as JSON, for a script.
        #[arg(long, conflicts_with_all = ["start", "stop"])]
        json: bool,
        /// Start the desktop session that the plan describes.
        #[arg(long, conflicts_with = "stop")]
        start: bool,
        /// Stop the running desktop session and release its display.
        #[arg(long)]
        stop: bool,
        /// The display a stop acts on, for example `:99`.
        ///
        /// Without it, a stop acts on the running session that holds the lowest
        /// display number.
        #[arg(long, requires = "stop", value_name = "DISPLAY")]
        display: Option<String>,
    },
    /// Print an image reference that pins the local image's digest.
    ///
    /// Paste the result into `containers.images`. A tag can move; a digest
    /// cannot, so a pinned entry runs the image the operator reviewed.
    Image {
        /// The image reference, for example `docker.io/library/alpine:3.20`.
        reference: String,
    },
    /// Read the screen once.
    ///
    /// Nothing is kept unless `--keep` is given: the command prints the frame's
    /// hash, its size, and its dimensions, which proves what was seen without
    /// becoming a copy of it.
    Capture {
        /// Write the frame into the data directory, sealed, mode 0600, for up to a day.
        #[arg(long)]
        keep: bool,
        /// Read one window instead of the whole screen, by X identifier, or `active`.
        #[arg(long, value_name = "ID|active")]
        window: Option<String>,
        /// Mark the frame as holding something sensitive: it goes to quarantine.
        #[arg(long)]
        sensitive: bool,
        /// Remove every quarantined frame now, and take no frame.
        #[arg(long)]
        purge: bool,
        /// Open one kept frame and write its PNG to standard output.
        #[arg(long, value_name = "SHA256")]
        show: Option<String>,
        /// Write the opened frame here instead of standard output.
        #[arg(long, value_name = "PATH", requires = "show")]
        out: Option<std::path::PathBuf>,
        /// Confirm without a terminal. Needed when nobody can be asked, as in a script.
        #[arg(long)]
        yes: bool,
    },
    /// Record, list, or revoke consent for one kind of capture.
    ///
    /// A capture reads the screen, the microphone, the camera, the clipboard, or the keyboard
    /// without the person typing anything, so taking one requires a record of consent on this
    /// machine. The record names the account, the time, and the expiry, and each kind is its
    /// own record: a consent to read the screen is not a consent to read the microphone.
    Consent {
        /// The consent action.
        #[command(subcommand)]
        action: ConsentAction,
    },
    /// Record from this machine's audio input.
    ///
    /// Off unless `clients.audio` is set. The recording is up to ten minutes, is sealed
    /// when it is kept, and outlives a kept screenshot: a recording is evidence, and a
    /// day is short.
    Audio {
        /// How many seconds to record.
        #[arg(long, value_name = "SECONDS", default_value_t = 10)]
        seconds: u64,
        /// Seal the recording into the data directory for seven days.
        #[arg(long)]
        keep: bool,
        /// Open one kept recording and write its WAV to standard output.
        #[arg(long, value_name = "SHA256")]
        show: Option<String>,
        /// Write the opened recording here instead of standard output.
        #[arg(long, value_name = "PATH", requires = "show")]
        out: Option<std::path::PathBuf>,
        /// Confirm without a terminal. Needed when nobody can be asked, as in a script.
        #[arg(long)]
        yes: bool,
    },
    /// Record the screen as an MJPEG AVI.
    ///
    /// Off unless `clients.video` is set. A recording is up to ten minutes at up to
    /// fifteen frames a second, sealed when it is kept, and a kept recording outlives a
    /// kept screenshot for the same reason audio does.
    Video {
        /// How many seconds to record.
        #[arg(long, value_name = "SECONDS", default_value_t = 5)]
        seconds: u64,
        /// How many frames a second.
        #[arg(long, value_name = "FPS", default_value_t = 5)]
        fps: u8,
        /// Seal the recording into the data directory for seven days.
        #[arg(long)]
        keep: bool,
        /// Open one kept recording and write its AVI to standard output.
        #[arg(long, value_name = "SHA256")]
        show: Option<String>,
        /// Write the opened recording here instead of standard output.
        #[arg(long, value_name = "PATH", requires = "show")]
        out: Option<std::path::PathBuf>,
        /// Confirm without a terminal. Needed when nobody can be asked, as in a script.
        #[arg(long)]
        yes: bool,
    },
    /// Read the clipboard, or put text on it.
    ///
    /// A read is a request to whichever window owns the selection, so it has a
    /// deadline. A write owns the selection for its lifetime and then gives it back.
    /// Content that looks like a secret is not printed without `--allow-sensitive`,
    /// because a clipboard is how a secret is most often moved between windows.
    Clipboard {
        /// Set the clipboard from standard input instead of reading it.
        #[arg(long)]
        set: bool,
        /// How long a write owns the clipboard, in seconds.
        #[arg(long, value_name = "SECONDS", default_value_t = clipboard::DEFAULT_OWN_SECS)]
        seconds: u64,
        /// Print a text that looks like a secret instead of refusing it.
        #[arg(long)]
        allow_sensitive: bool,
        /// Confirm without a terminal. Needed when nobody can be asked, as in a script.
        #[arg(long)]
        yes: bool,
    },
    /// Send input to the display, through XTEST.
    ///
    /// The whole input is one action and one audit row: the row records how many keys
    /// or clicks and never the characters typed.
    Input {
        /// Type this text.
        #[arg(long, value_name = "TEXT")]
        text: Option<String>,
        /// Press one key by name, as in `Return` or `Escape`.
        #[arg(long, value_name = "KEYSYM")]
        key: Option<String>,
        /// Click at this position, as `X,Y`.
        #[arg(long, value_name = "X,Y")]
        click: Option<String>,
        /// Confirm without a terminal. Needed when nobody can be asked, as in a script.
        #[arg(long)]
        yes: bool,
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
    // A job can daemonise: a double fork with `setsid` leaves the process group
    // that the runner kills. Declaring this process the subreaper of its
    // descendants is what makes such a process findable afterwards, because the
    // kernel hands it here instead of to init.
    let subreaper = daemon::become_subreaper();
    let cli = Cli::parse();
    if !subreaper && matches!(cli.command, Command::Connect) {
        tracing::warn!(
            "this process is not a child subreaper, so a job that daemonises may survive its job"
        );
    }
    let result = match cli.command {
        Command::Check => doctor::check(cli.config.as_deref()),
        Command::Capture {
            keep,
            window,
            sensitive,
            purge,
            show,
            out,
            yes,
        } => match show {
            Some(frame) => agent_capture_show(cli.config.as_deref(), &frame, out.as_deref()),
            None if purge => agent_capture_purge(cli.config.as_deref()),
            None => agent_capture(
                cli.config.as_deref(),
                keep,
                window.as_deref(),
                sensitive,
                yes,
            ),
        },
        Command::Audio {
            seconds,
            keep,
            show,
            out,
            yes,
        } => match show {
            Some(sha) => agent_audio_show(cli.config.as_deref(), &sha, out.as_deref()),
            None => agent_audio(cli.config.as_deref(), seconds, keep, yes),
        },
        Command::Video {
            seconds,
            fps,
            keep,
            show,
            out,
            yes,
        } => match show {
            Some(sha) => agent_media_show(cli.config.as_deref(), &sha, out.as_deref(), "video"),
            None => agent_video(cli.config.as_deref(), seconds, fps, keep, yes),
        },
        Command::Clipboard {
            set,
            seconds,
            allow_sensitive,
            yes,
        } => agent_clipboard(cli.config.as_deref(), set, seconds, allow_sensitive, yes),
        Command::Input {
            text,
            key,
            click,
            yes,
        } => agent_input(
            cli.config.as_deref(),
            text.as_deref(),
            key.as_deref(),
            click.as_deref(),
            yes,
        ),
        Command::Doctor { json } => agent_doctor(cli.config.as_deref(), json),
        Command::Desktop {
            json,
            start,
            stop,
            display,
        } => agent_desktop(cli.config.as_deref(), json, start, stop, display.as_deref()),
        Command::Panic { reason } => agent_panic(cli.config.as_deref(), &reason),
        Command::Resume => agent_resume(cli.config.as_deref()),
        Command::Hold { action } => agent_hold(cli.config.as_deref(), action),
        Command::Persist { action } => agent_persist(cli.config.as_deref(), action),
        Command::Consent { action } => agent_consent(cli.config.as_deref(), action),
        Command::Image { reference } => agent_image(cli.config.as_deref(), &reference),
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
        } => return sandbox_exec(&read, &write, seccomp, probe, &argv),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(code = error.code(), error = %error, "command failed");
            ExitCode::FAILURE
        }
    }
}

/// Runs one `sandbox-exec` command and returns the exit code it asks for.
///
/// The probe runs in a child that exits, so the agent keeps its own system calls.
fn sandbox_exec(
    read: &[std::path::PathBuf],
    write: &[std::path::PathBuf],
    seccomp: bool,
    probe: bool,
    argv: &[String],
) -> ExitCode {
    if probe {
        return match crate::seccomp::probe() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("aerie-agent sandbox-exec: {error}");
                ExitCode::from(crate::seccomp::EXIT_FILTER_FAILED)
            }
        };
    }
    match landlock_sandbox::run(read, write, seccomp, argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => sandbox_error(error),
    }
}

/// Maps a sandbox failure to its exit code, keeping the failure closed.
fn sandbox_error(error: landlock_sandbox::SandboxError) -> ExitCode {
    match error {
        landlock_sandbox::SandboxError::Ruleset(message) => {
            // Keep the failure closed: the job did not run, and the runner
            // can tell this exit code from a job failure.
            eprintln!("aerie-agent sandbox-exec: {message}");
            ExitCode::from(landlock_sandbox::EXIT_RULESET_FAILED)
        }
        landlock_sandbox::SandboxError::Seccomp(message) => {
            // The caller asked for the filter, so a filter that does not
            // install stops the job instead of running it without one.
            eprintln!("aerie-agent sandbox-exec: {message}");
            ExitCode::from(crate::seccomp::EXIT_FILTER_FAILED)
        }
        landlock_sandbox::SandboxError::Exec(error) => {
            let error = AerieError::Internal(error.to_string());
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

/// Lists the held jobs, or decides one so the runner kills its group or resumes it.
///
/// A hold keeps a frozen process group alive after an unknown-failure stop, so
/// triage can read its state. Nothing decides a hold on a deadline: the owner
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
                    job.decision.map_or("held", hold::Decision::as_str),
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
        HoldAction::Resume { job_id } => {
            hold::resume(&data_dir, &job_id)?;
            tracing::warn!(job_id = %job_id, "the held job is resumed; the runner continues its group");
            Ok(())
        }
    }
}

/// Records, lists, or revokes consent for one kind of capture.
///
/// The account is the one this agent runs as, taken from the operating system, because a
/// consent that named nobody would be a record of a decision no person made. The command runs
/// on the machine that captures, so the person who runs it is the person whose screen it is.
fn agent_consent(config_path: Option<&std::path::Path>, action: ConsentAction) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    let dir = data_dir(&config)?;
    let now = aerie_core::now_unix();
    match action {
        ConsentAction::Record { kind, hours } => {
            let kind = consent::Kind::parse(&kind)?;
            let record = consent::grant(&dir, kind, hours, &consent::account(), now)?;
            eprintln!(
                "{} consent recorded until {}; a capture now prints a line before it reads",
                record.kind, record.expires_at
            );
            println!(
                "{}\t{}\t{}\t{}",
                record.kind, record.account, record.granted_at, record.expires_at
            );
            Ok(())
        }
        ConsentAction::List => {
            let records = consent::list(&dir)?;
            if records.is_empty() {
                eprintln!("no capture consent on this machine");
                return Ok(());
            }
            for record in records {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    record.kind,
                    record.account,
                    record.granted_at,
                    record.expires_at,
                    if record.live(now) { "live" } else { "expired" }
                );
            }
            Ok(())
        }
        ConsentAction::Revoke { kind } => {
            let kind = consent::Kind::parse(&kind)?;
            if consent::revoke(&dir, kind)? {
                println!("{} consent revoked", kind.as_str());
            } else {
                println!("no {} consent to revoke", kind.as_str());
            }
            Ok(())
        }
    }
}

/// Runs the persistence commands.
///
/// A check writes one audit row for each change it found and restored, so an
/// operator can see what was put back and when.
#[cfg(not(unix))]
fn agent_persist(config_path: Option<&std::path::Path>, _action: PersistAction) -> Result<()> {
    let _ = config_path;
    // The watchdog records file modes and compares them under the agent's own user, which
    // is a Unix model. The command stays so a script written for Linux says what is
    // missing instead of failing on an unknown subcommand.
    Err(AerieError::Config(
        "the persistence watchdog is not built for this platform".to_owned(),
    ))
}

/// Runs the persistence commands.
///
/// A check writes one audit row for each change it found and restored, so an
/// operator can see what was put back and when.
#[cfg(unix)]
fn agent_persist(config_path: Option<&std::path::Path>, action: PersistAction) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    let data_dir = data_dir(&config)?;
    match action {
        PersistAction::Baseline => persist_baseline(&config, &data_dir),
        PersistAction::Check => persist_check(&config, &data_dir),
        PersistAction::Diff { path } => {
            // The path is listed rather than trusted: the baseline is the authority on what this
            // machine protects, and a typo should say so instead of reading any file.
            let text = persist::describe_change(&data_dir, &path)?;
            print!("{text}");
            Ok(())
        }
        PersistAction::History { path } => persist_history(&data_dir, &path),
        PersistAction::Status => persist_status(&config, &data_dir),
    }
}

/// Records the current contents of every protected file as the baseline.
#[cfg(unix)]
fn persist_baseline(config: &AgentConfig, data_dir: &std::path::Path) -> Result<()> {
    if config.persist.paths.is_empty() {
        return Err(AerieError::Config(
            "the config has no persist.paths; add the files that this machine protects".to_owned(),
        ));
    }
    let entries = persist::record(data_dir, &config.persist.paths, config.persist.history_keep)?;
    for entry in &entries {
        println!("{}\t{}", entry.sha256, entry.path);
    }
    tracing::info!(files = entries.len(), "persistence baseline recorded");
    Ok(())
}

/// Compares every protected file and restores what a grant does not cover.
#[cfg(unix)]
fn persist_check(config: &AgentConfig, data_dir: &std::path::Path) -> Result<()> {
    // The check consults the grants this machine holds before it reverts, so a
    // manual check is the same path the watch and the job runner take.
    let machine_id = config.machine_id.clone().unwrap_or_default();
    let settled = crate::persist_approval::settle(config, &machine_id, data_dir)?;
    if settled.is_empty() {
        println!("no protected file changed");
        return Ok(());
    }
    // The same rows the runner writes after a job, so a manual check and
    // an automatic one leave the same record. A store that will not open
    // is a warning and not a failure: the change already happened.
    if let Err(error) = runtime()?.block_on(audit_persist_changes(data_dir, &machine_id, &settled))
    {
        tracing::warn!(%error, "the store did not open, so the change is not audited");
    }
    for change in &settled.approved {
        println!(
            "{}\tapproved\t{}",
            change.path,
            change.approved.as_deref().unwrap_or("no approval")
        );
    }
    for rollback in &settled.rolled_back {
        println!(
            "{}\trolled back\t{} -> {}\t{}",
            rollback.path, rollback.from, rollback.to, rollback.approval_id
        );
    }
    for change in &settled.reverted {
        println!(
            "{}\t{}\t{}",
            change.path,
            if change.reverted {
                "reverted"
            } else {
                "NOT reverted"
            },
            change
                .problem
                .as_deref()
                .unwrap_or("the file matches the baseline again")
        );
    }
    if settled.reverted.iter().any(|change| !change.reverted) {
        return Err(AerieError::Storage(
            "a protected file changed and could not be restored".to_owned(),
        ));
    }
    Ok(())
}

/// Lists the baselines this machine replaced, newest first.
#[cfg(unix)]
fn persist_history(data_dir: &std::path::Path, path: &str) -> Result<()> {
    let versions = persist::versions(data_dir, path)?;
    if versions.is_empty() {
        println!("{path} has no kept version; nothing has replaced its baseline");
        return Ok(());
    }
    for version in versions {
        println!(
            "{}\t{}\t{}\t{}",
            version.sha256, version.replaced_at, version.replaced_by, version.path
        );
    }
    Ok(())
}

/// Lists the baseline without touching a file, and says how long a change survives.
#[cfg(unix)]
fn persist_status(config: &AgentConfig, data_dir: &std::path::Path) -> Result<()> {
    // The interval is part of the answer: an operator asking what the guard
    // covers also wants to know how long a change survives.
    if config.persist.interval_secs == 0 {
        println!("watch off; the check runs after each job and on demand");
    } else {
        println!(
            "watch every {} s while the agent serves",
            config.persist.interval_secs
        );
    }
    let entries = persist::read_baseline(data_dir)?;
    if entries.is_empty() {
        println!("no persistence baseline on this machine");
        return Ok(());
    }
    for entry in &entries {
        println!("{}\t{}", entry.sha256, entry.path);
    }
    Ok(())
}

/// Writes one audit row for each persistence change.
#[cfg(unix)]
async fn audit_persist_changes(
    data_dir: &std::path::Path,
    machine_id: &str,
    settled: &crate::persist_approval::Settled,
) -> Result<()> {
    let store = aerie_store::Store::open(&data_dir.join("aerie.db")).await?;
    for (action, detail) in crate::persist_approval::audit_rows(settled) {
        if let Err(error) =
            aerie_store::append_audit(store.pool(), None, Some(machine_id), action, &detail).await
        {
            tracing::warn!(%error, action, "the persistence audit row failed");
        }
    }
    store.close().await;
    Ok(())
}

/// The actions of `aerie-agent persist`.
/// Consent actions.
#[derive(Debug, Subcommand)]
enum ConsentAction {
    /// Record consent for one kind of capture.
    Record {
        /// `screen`, `audio`, `video`, `clipboard`, or `input`.
        #[arg(long)]
        kind: String,
        /// How many hours the consent lasts, up to 720.
        #[arg(long, default_value_t = 24)]
        hours: u64,
    },
    /// List the consents on this machine, live or expired.
    List,
    /// Remove the consent for one kind.
    Revoke {
        /// `screen`, `audio`, `video`, `clipboard`, or `input`.
        #[arg(long)]
        kind: String,
    },
}

#[derive(Debug, Subcommand)]
enum PersistAction {
    /// Record the current contents of every protected file as the baseline.
    Baseline,
    /// Compare every protected file and restore what changed.
    Check,
    /// List the baseline without touching a file.
    Status,
    /// Show what changed in one protected file, with its lines.
    ///
    /// The text stays on this machine: the hub is told counts and classes, and never
    /// content (ADR 0035). Run this where the file is, read it, then decide whether to
    /// approve.
    Diff {
        /// The absolute path of the protected file.
        path: String,
    },
    /// List the baselines this machine replaced, newest first.
    ///
    /// Each line is the hash of a copy that is still on this machine and the approval that
    /// replaced it. `aerie-hub persist rollback` names one of these hashes.
    History {
        /// The absolute path of the protected file.
        path: String,
    },
}

/// Prints the reference with the local image's digest.
///
/// The runtime is the authority: it reads the local store, so the digest printed
/// here is the digest of the image that would run.
fn agent_image(config_path: Option<&std::path::Path>, reference: &str) -> aerie_core::Result<()> {
    let config = config::AgentConfig::load(config_path)?;
    let (binary, _) = container::runtime(&config)?;
    let output = std::process::Command::new(binary)
        .args(["image", "inspect", "--format", "{{.Digest}}", reference])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| aerie_core::AerieError::Storage(format!("{binary} image inspect: {e}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(aerie_core::AerieError::NotFound(format!(
            "the local {reference}: {}",
            message.trim()
        )));
    }
    let digest = String::from_utf8_lossy(&output.stdout);
    let digest = digest.trim();
    if !digest.starts_with("sha256:") {
        return Err(aerie_core::AerieError::Invalid(format!(
            "{reference} reports the digest {digest}, which is not a sha256 digest"
        )));
    }
    let base = container::reference_base(reference);
    println!("{base}@{digest}");
    Ok(())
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
    /// Resume one held job, so it finishes its work.
    ///
    /// The group is brought back and its output is read to the end, because the reader outlives
    /// the freeze. A resumed job is a job whose evidence was read and judged safe to continue.
    Resume {
        /// The job identifier, as `hold list` prints it.
        #[arg(long)]
        job_id: String,
    },
}

/// Reports, starts, or stops a desktop session.
///
/// With no flag it reports the plan and changes nothing. A start runs the
/// runtime to completion, because the container is detached, and records the
/// container identifier so a stop can find it. The runtime is a plain
/// `std::process::Command` rather than a tokio one, so the command stays
/// synchronous like the rest of the CLI.
fn agent_desktop(
    config_path: Option<&std::path::Path>,
    as_json: bool,
    start: bool,
    stop: bool,
    display: Option<&str>,
) -> Result<()> {
    let config = crate::config::AgentConfig::load(config_path)?;
    let dir = data_dir(&config)?;
    if stop {
        return desktop_stop(&config, &dir, display);
    }
    let plan = crate::container::desktop_plan(&config, &dir)?;
    if start {
        return desktop_start(&config, &dir, &plan);
    }
    if as_json {
        println!(
            "{}",
            serde_json::json!({
                "runtime": plan.runtime,
                "image": plan.image,
                "display": plan.display,
            })
        );
    } else {
        println!(
            "runtime {} image {} display {}",
            plan.runtime, plan.image, plan.display
        );
    }
    Ok(())
}

/// Starts the desktop session of a plan and records its container identifier.
///
/// A start that fails removes the display lock, so a failed attempt does not
/// hold the display against the next one. The error names the display and the
/// reason the runtime gave.
fn desktop_start(
    config: &AgentConfig,
    dir: &std::path::Path,
    plan: &crate::container::DesktopPlan,
) -> Result<()> {
    let lock = crate::container::desktop_lock(dir, &plan.display);
    let identifier_file = crate::container::desktop_cidfile(dir, &plan.display);
    let cleanup = || {
        let _ = std::fs::remove_file(&lock);
        let _ = std::fs::remove_file(&identifier_file);
    };
    let argv = crate::container::desktop_start_command(config, dir, plan).inspect_err(|_| {
        cleanup();
    })?;
    let output = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .map_err(|error| {
            cleanup();
            AerieError::Internal(format!(
                "the desktop on {} did not start: {error}",
                plan.display
            ))
        })?;
    let identifier = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || identifier.is_empty() {
        cleanup();
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.trim();
        return Err(AerieError::Internal(if reason.is_empty() {
            format!(
                "the desktop on {} did not start: {} gave no reason",
                plan.display, plan.runtime
            )
        } else {
            format!("the desktop on {} did not start: {reason}", plan.display)
        }));
    }
    std::fs::write(&identifier_file, &identifier).map_err(|error| {
        cleanup();
        AerieError::Storage(format!(
            "desktop identifier file {}: {error}",
            identifier_file.display()
        ))
    })?;
    println!("started {} on {}", plan.image, plan.display);
    Ok(())
}

/// Stops the desktop session of a display and releases it.
///
/// Without a display, the running session with the lowest number is stopped. A
/// missing identifier file is not a failure: the session may never have started,
/// or the file may already be gone, so the display lock is released either way.
fn desktop_stop(
    config: &AgentConfig,
    dir: &std::path::Path,
    requested: Option<&str>,
) -> Result<()> {
    let session = match requested {
        Some(display) => display.to_owned(),
        None => crate::container::desktop_display_in_use(dir).ok_or_else(|| {
            AerieError::NotFound("no desktop session is running on this machine".to_owned())
        })?,
    };
    let identifier_file = crate::container::desktop_cidfile(dir, &session);
    let identifier = std::fs::read_to_string(&identifier_file)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    if identifier.is_empty() {
        tracing::warn!(
            session = %session,
            path = %identifier_file.display(),
            "no container identifier for the desktop; releasing the display only"
        );
    } else {
        let (runtime, _) = crate::container::runtime(config)?;
        let argv = crate::container::desktop_stop_argv(runtime, &identifier);
        let output = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .map_err(|error| {
                AerieError::Internal(format!(
                    "removing the desktop container {identifier} failed: {error}"
                ))
            })?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            return Err(AerieError::Internal(format!(
                "removing the desktop container {identifier} failed: {}",
                reason.trim()
            )));
        }
    }
    let _ = std::fs::remove_file(crate::container::desktop_lock(dir, &session));
    let _ = std::fs::remove_file(&identifier_file);
    println!("stopped {session}");
    Ok(())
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
    // An enrolled agent carries its identifier on disk and not in the config,
    // so the identity is the second place to look and the one a real
    // installation has.
    let machine_id = match config.machine_id.clone() {
        Some(id) => id,
        None => transport::Identity::load(&data_dir)?.machine_id.to_string(),
    };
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
                container: None,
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
                secrets: &[],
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

/// Takes one screenshot and audits it.
///
/// The audit row names the hash, the size, and the dimensions, and never the
/// pixels: a screenshot is the one artefact whose contents the log must not hold.
/// Requires a live consent, asks the person at this machine, and records both.
///
/// The order is the control: the record first, because a machine that has not been told captures
/// nothing; then the question, because a standing permission is not an answer to "now?"; and only
/// then the line and the audit row that say the capture is happening. Nothing between here and the
/// frame can undo a refusal, because a refusal returns.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when there is no live consent, or when the confirmation was
/// not given, and [`AerieError::Storage`] when the consent record cannot be read.
fn confirm_capture(dir: &std::path::Path, kind: consent::Kind, yes: bool) -> Result<()> {
    let now = aerie_core::now_unix();
    let consent = consent::require(dir, kind, now)?;
    let confirmation = consent::confirm(kind, &consent.account, &consent, yes)?;
    consent::announce(dir, kind, &consent);
    audit_confirmation(dir, kind, &consent, confirmation);
    Ok(())
}

/// Records that a capture was confirmed, and how.
///
/// A confirmation typed at a terminal and one given by `--yes` are not the same act, and the
/// difference is what an owner reads later to see that a machine captured with nobody present. A
/// failure to write the row is a warning: the capture was allowed by a person, and the audit chain
/// records the frame it produced either way.
fn audit_confirmation(
    dir: &std::path::Path,
    kind: consent::Kind,
    consent: &consent::Consent,
    confirmation: consent::Confirmation,
) {
    let Ok(runtime) = runtime() else {
        return;
    };
    let Ok(store) = runtime.block_on(aerie_store::Store::open(&dir.join("aerie.db"))) else {
        return;
    };
    let detail = serde_json::json!({
        "kind": kind.as_str(),
        "account": consent.account,
        "source": confirmation.as_str(),
        "expires_at": consent.expires_at,
    });
    if let Err(error) = runtime.block_on(aerie_store::append_audit(
        store.pool(),
        None,
        None,
        "capture.confirmed",
        &detail,
    )) {
        tracing::warn!(%error, "the audit row that confirmed a capture failed");
    }
    runtime.block_on(store.close());
}

fn agent_capture(
    config_path: Option<&std::path::Path>,
    keep: bool,
    window: Option<&str>,
    sensitive: bool,
    yes: bool,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    // The consent and the confirmation come before the backend is chosen and before the key is
    // read, so a refused capture does not open a display, touch the store, or produce a frame.
    confirm_capture(&dir, consent::Kind::Screen, yes)?;
    // The key a kept frame is sealed with comes from this machine's identity, so the
    // frame can be opened here and nowhere else.
    let key = capture_key(&dir)?;
    let target = match window {
        Some(text) => capture::Target::parse(text)?,
        None => capture::Target::Screen,
    };
    let backend: Box<dyn capture::Capture> = match backend_for(target, portal::is_wayland())? {
        Backend::Portal { interactive } => Box::new(portal::PortalCapture { interactive }),
        Backend::X11(capture::Target::Screen) => Box::new(capture::X11Capture::screen()),
        // On a platform with no X11 the backend is a unit value that refuses, so the
        // target is dropped rather than carried in a field that does not exist.
        #[cfg(unix)]
        Backend::X11(target) => Box::new(capture::X11Capture { target }),
        #[cfg(not(unix))]
        Backend::X11(_) => Box::new(capture::X11Capture),
    };
    let retention = if sensitive {
        capture::Retention::Quarantine
    } else if keep {
        capture::Retention::Keep
    } else {
        capture::Retention::Discard
    };
    let taken = capture::take(backend.as_ref(), &dir, retention, key.as_ref())?;
    let action = match retention {
        capture::Retention::Discard => "capture.discarded",
        capture::Retention::Keep => "capture.taken",
        capture::Retention::Quarantine => "capture.quarantined",
    };
    if let Ok(store) = runtime()?.block_on(aerie_store::Store::open(&dir.join("aerie.db"))) {
        let detail = serde_json::json!({
            "sha256": taken.sha256,
            "bytes": taken.bytes,
            "width": taken.width,
            "height": taken.height,
            "kept": taken.path.is_some(),
            "quarantined": retention == capture::Retention::Quarantine,
            "window": window,
            "pruned": taken.pruned,
        });
        if let Err(error) = runtime()?.block_on(aerie_store::append_audit(
            store.pool(),
            None,
            None,
            action,
            &detail,
        )) {
            tracing::warn!(%error, "the audit row for a capture failed");
        }
        runtime()?.block_on(store.close());
    }
    println!("{}", taken.sha256);
    println!("{}x{}", taken.width, taken.height);
    println!("{} bytes", taken.bytes);
    match (&taken.path, retention) {
        (Some(path), capture::Retention::Quarantine) => {
            println!("quarantined at {} for fifteen minutes", path.display());
            println!("release it with --show, or remove it now with capture --purge");
        }
        (Some(path), _) => println!("sealed at {}", path.display()),
        (None, _) => println!("not kept"),
    }
    Ok(())
}

/// How long a kept recording lives: the plan's seven days.
pub const MEDIA_KEEP_FOR_SECS: i64 = 7 * 24 * 60 * 60;

/// The directory a recording is kept in.
const MEDIA_DIR: &str = "media";

/// Records audio, and seals it when it is kept.
fn agent_audio(
    config_path: Option<&std::path::Path>,
    seconds: u64,
    keep: bool,
    yes: bool,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    if !config.clients.audio {
        return Err(AerieError::PolicyDenied(
            "audio capture is off on this machine; set clients.audio in the agent config"
                .to_owned(),
        ));
    }
    let dir = data_dir(&config)?;
    confirm_capture(&dir, consent::Kind::Audio, yes)?;
    let wav = audio::record(seconds)?;
    let sha256 = aerie_core::hash::sha256_hex(&wav);
    let mut kept = None;
    if keep {
        let key = capture_key(&dir)?.ok_or_else(|| {
            AerieError::Config(
                "--keep needs this machine's identity: the recording is sealed with a key \
                 derived from it"
                    .to_owned(),
            )
        })?;
        let media = dir.join(MEDIA_DIR);
        std::fs::create_dir_all(&media)
            .map_err(|e| AerieError::Storage(format!("create the media directory: {e}")))?;
        let pruned = capture::prune_expired(&media, MEDIA_KEEP_FOR_SECS).unwrap_or(0);
        let path = media.join(format!("{sha256}.{}", capture::SEALED_EXTENSION));
        capture::write_private(&path, &capture::seal(&key, &wav)?)?;
        tracing::info!(pruned, "old recordings were pruned");
        kept = Some(path);
    }
    audit_clipboard(
        &dir,
        if kept.is_some() {
            "audio.recorded"
        } else {
            "audio.discarded"
        },
        &serde_json::json!({
            "seconds": seconds,
            "bytes": wav.len(),
            "sha256": sha256,
            "kept": kept.is_some(),
        }),
    );
    println!("{sha256}");
    println!("{} bytes", wav.len());
    match &kept {
        Some(path) => println!("sealed at {}", path.display()),
        None => println!("not kept"),
    }
    Ok(())
}

/// Records the screen and seals it when it is kept.
fn agent_video(
    config_path: Option<&std::path::Path>,
    seconds: u64,
    fps: u8,
    keep: bool,
    yes: bool,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    if !config.clients.video {
        return Err(AerieError::PolicyDenied(
            "screen recording is off on this machine; set clients.video in the agent config"
                .to_owned(),
        ));
    }
    let dir = data_dir(&config)?;
    confirm_capture(&dir, consent::Kind::Video, yes)?;
    let backend: Box<dyn capture::Capture> =
        match backend_for(capture::Target::Screen, portal::is_wayland())? {
            Backend::Portal { interactive } => Box::new(portal::PortalCapture { interactive }),
            Backend::X11(_) => Box::new(capture::X11Capture::screen()),
        };
    let (avi, frames) = video::record(backend.as_ref(), seconds, fps)?;
    let sha256 = aerie_core::hash::sha256_hex(&avi);
    let mut kept = None;
    if keep {
        kept = Some(keep_media(&dir, &sha256, &avi)?);
    }
    audit_clipboard(
        &dir,
        if kept.is_some() {
            "video.recorded"
        } else {
            "video.discarded"
        },
        &serde_json::json!({
            "seconds": seconds,
            "fps": fps,
            "frames": frames,
            "bytes": avi.len(),
            "sha256": sha256,
            "kept": kept.is_some(),
        }),
    );
    println!("{sha256}");
    println!("{frames} frames, {} bytes", avi.len());
    match &kept {
        Some(path) => println!("sealed at {}", path.display()),
        None => println!("not kept"),
    }
    Ok(())
}

/// Seals one recording into the media directory and returns its path.
fn keep_media(dir: &std::path::Path, sha256: &str, bytes: &[u8]) -> Result<std::path::PathBuf> {
    let key = capture_key(dir)?.ok_or_else(|| {
        AerieError::Config(
            "--keep needs this machine's identity: the recording is sealed with a key derived \
             from it"
                .to_owned(),
        )
    })?;
    let media = dir.join(MEDIA_DIR);
    std::fs::create_dir_all(&media)
        .map_err(|e| AerieError::Storage(format!("create the media directory: {e}")))?;
    let pruned = capture::prune_expired(&media, MEDIA_KEEP_FOR_SECS).unwrap_or(0);
    tracing::debug!(pruned, "old recordings were pruned");
    let path = media.join(format!("{sha256}.{}", capture::SEALED_EXTENSION));
    capture::write_private(&path, &capture::seal(&key, bytes)?)?;
    Ok(path)
}

/// Opens one kept audio or video recording and writes it out.
fn agent_media_show(
    config_path: Option<&std::path::Path>,
    sha: &str,
    out: Option<&std::path::Path>,
    kind: &str,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    let key = capture_key(&dir)?.ok_or_else(|| {
        AerieError::Config(
            "there is no machine identity, so a sealed recording cannot open".to_owned(),
        )
    })?;
    let name = sha.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return Err(AerieError::Invalid(format!(
            "{name} is not a recording identifier"
        )));
    }
    let path = dir
        .join(MEDIA_DIR)
        .join(format!("{name}.{}", capture::SEALED_EXTENSION));
    let sealed = std::fs::read(&path).map_err(|e| {
        AerieError::NotFound(format!("recording {name} in {}: {e}", path.display()))
    })?;
    let bytes = capture::open(&key, &sealed)?;
    if let Some(out) = out {
        std::fs::write(out, &bytes)
            .map_err(|e| AerieError::Storage(format!("write {}: {e}", out.display())))?;
        println!("{}", out.display());
    } else {
        use std::io::Write as _;
        std::io::stdout()
            .write_all(&bytes)
            .map_err(|e| AerieError::Storage(format!("write the recording: {e}")))?;
    }
    audit_clipboard(
        &dir,
        &format!("{kind}.exported"),
        &serde_json::json!({ "sha256": name, "bytes": bytes.len() }),
    );
    Ok(())
}

/// Opens one kept audio recording and writes it out.
fn agent_audio_show(
    config_path: Option<&std::path::Path>,
    sha: &str,
    out: Option<&std::path::Path>,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    let key = capture_key(&dir)?.ok_or_else(|| {
        AerieError::Config(
            "there is no machine identity, so a sealed recording cannot open".to_owned(),
        )
    })?;
    let name = sha.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return Err(AerieError::Invalid(format!(
            "{name} is not a recording identifier"
        )));
    }
    let path = dir
        .join(MEDIA_DIR)
        .join(format!("{name}.{}", capture::SEALED_EXTENSION));
    let sealed = std::fs::read(&path).map_err(|e| {
        AerieError::NotFound(format!("recording {name} in {}: {e}", path.display()))
    })?;
    let wav = capture::open(&key, &sealed)?;
    if let Some(out) = out {
        std::fs::write(out, &wav)
            .map_err(|e| AerieError::Storage(format!("write {}: {e}", out.display())))?;
        println!("{}", out.display());
    } else {
        use std::io::Write as _;
        std::io::stdout()
            .write_all(&wav)
            .map_err(|e| AerieError::Storage(format!("write the recording: {e}")))?;
    }
    audit_clipboard(
        &dir,
        "audio.exported",
        &serde_json::json!({ "sha256": name, "bytes": wav.len() }),
    );
    Ok(())
}

/// Refuses the clipboard on a machine that has not opted in.
///
/// The clipboard is off by default like the terminal and the file browser: it is a
/// window into whatever the person on the machine copied last.
fn clipboard_allowed(config: &AgentConfig) -> Result<()> {
    if config.clients.clipboard {
        return Ok(());
    }
    Err(AerieError::PolicyDenied(
        "the clipboard is off on this machine; set clients.clipboard in the agent config"
            .to_owned(),
    ))
}

/// Refuses input injection on a machine that has not opted in.
///
/// Injection drives whatever has the focus, which is the strongest of the client
/// surfaces, so it is the one with the least reason to be on by default.
fn input_allowed(config: &AgentConfig) -> Result<()> {
    if config.clients.input {
        return Ok(());
    }
    Err(AerieError::PolicyDenied(
        "input injection is off on this machine; set clients.input in the agent config".to_owned(),
    ))
}

/// Reads the clipboard or writes it, and audits what was done without the content.
fn agent_clipboard(
    config_path: Option<&std::path::Path>,
    set: bool,
    seconds: u64,
    allow_sensitive: bool,
    yes: bool,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    clipboard_allowed(&config)?;
    let dir = data_dir(&config)?;
    // Reading the clipboard is the capture. Writing it is the person putting something there,
    // so only a read asks for consent and a confirmation.
    if !set {
        confirm_capture(&dir, consent::Kind::Clipboard, yes)?;
    }
    let (action, detail, message) = if set {
        use std::io::Read as _;
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| AerieError::Storage(format!("read the text: {e}")))?;
        clipboard::set(&text, seconds)?;
        let detail = serde_json::json!({
            "bytes": text.len(),
            "sha256": aerie_core::hash::sha256_hex(text.as_bytes()),
            "owned_for_seconds": seconds,
        });
        (
            "clipboard.write",
            detail,
            format!("wrote {} bytes to the clipboard", text.len()),
        )
    } else {
        let read = clipboard::read()?;
        let detail = serde_json::json!({
            "bytes": read.text.len(),
            "sha256": aerie_core::hash::sha256_hex(read.text.as_bytes()),
            "sensitive": read.sensitive.is_some(),
        });
        if let Some(reason) = read.sensitive {
            // The content is not printed and not stored: the row says a secret was
            // there, and the operator decides what to do about it.
            if !allow_sensitive {
                audit_clipboard(&dir, "clipboard.read", &detail);
                return Err(AerieError::PolicyDenied(format!(
                    "the clipboard holds {reason}; pass --allow-sensitive to print it anyway"
                )));
            }
        }
        println!("{}", read.text);
        (
            "clipboard.read",
            detail,
            format!("read {} bytes from the clipboard", read.text.len()),
        )
    };
    audit_clipboard(&dir, action, &detail);
    println!("{message}");
    Ok(())
}

/// Writes one clipboard audit row.
fn audit_clipboard(dir: &std::path::Path, action: &str, detail: &serde_json::Value) {
    let Ok(runtime) = runtime() else {
        return;
    };
    let Ok(store) = runtime.block_on(aerie_store::Store::open(&dir.join("aerie.db"))) else {
        return;
    };
    if let Err(error) = runtime.block_on(aerie_store::append_audit(
        store.pool(),
        None,
        None,
        action,
        detail,
    )) {
        tracing::warn!(%error, "the audit row for a clipboard action failed");
    }
    runtime.block_on(store.close());
}

/// Sends one input action and audits the summary.
fn agent_input(
    config_path: Option<&std::path::Path>,
    text: Option<&str>,
    key: Option<&str>,
    click: Option<&str>,
    yes: bool,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    input_allowed(&config)?;
    if !input::available()? {
        return Err(AerieError::Config(
            "this display does not offer the XTEST extension, so input cannot be sent".to_owned(),
        ));
    }
    let dir = data_dir(&config)?;
    confirm_capture(&dir, consent::Kind::Input, yes)?;
    let action = match (text, key, click) {
        (None, None, None) => {
            return Err(AerieError::Invalid(
                "give --text, --key, or --click: an input command does nothing on its own"
                    .to_owned(),
            ));
        }
        (Some(text), None, None) => input::Action::Text(text.to_owned()),
        (None, Some(key), None) => input::Action::Key(key.to_owned()),
        (None, None, Some(click)) => input::Action::Click(input::Point::parse(click)?),
        _ => {
            return Err(AerieError::Invalid(
                "give one of --text, --key, or --click, not two".to_owned(),
            ));
        }
    };
    let summary = action.summary();
    input::send(&action)?;
    audit_clipboard(
        &dir,
        "input.sent",
        &serde_json::json!({ "summary": summary }),
    );
    println!("{summary}");
    Ok(())
}

/// The backend one capture uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backend {
    /// The desktop portal, over D-Bus.
    Portal {
        /// Ask the portal to show its picker.
        interactive: bool,
    },
    /// The X server, at one target.
    X11(capture::Target),
}

/// Chooses the backend for one capture.
///
/// A Wayland session has no root window that holds the whole screen. Xwayland does have
/// a root, but it holds the X11 clients only, so a compositor that runs both would give
/// a frame with the native windows missing and no sign that they were. That is why the
/// session, and not the presence of `DISPLAY`, decides.
///
/// # Errors
///
/// Returns [`AerieError::Config`] for a window identifier on a Wayland session, which the
/// portal cannot take: the compositor owns the surfaces and its own picker is the only
/// way to name one.
fn backend_for(target: capture::Target, wayland: bool) -> Result<Backend> {
    if !wayland {
        return Ok(Backend::X11(target));
    }
    match target {
        capture::Target::Screen => Ok(Backend::Portal { interactive: false }),
        capture::Target::Active => Ok(Backend::Portal { interactive: true }),
        capture::Target::Window(_) => Err(AerieError::Config(
            "a Wayland session cannot capture a window by identifier; use --window active and \
             pick it in the portal's dialog"
                .to_owned(),
        )),
    }
}

/// Removes every quarantined frame and audits how many went.
fn agent_capture_purge(config_path: Option<&std::path::Path>) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    let removed = capture::purge(&dir.join("captures"))?;
    if let Ok(store) = runtime()?.block_on(aerie_store::Store::open(&dir.join("aerie.db"))) {
        let detail = serde_json::json!({ "removed": removed });
        if let Err(error) = runtime()?.block_on(aerie_store::append_audit(
            store.pool(),
            None,
            None,
            "capture.purged",
            &detail,
        )) {
            tracing::warn!(%error, "the audit row for a purge failed");
        }
        runtime()?.block_on(store.close());
    }
    println!("{removed} quarantined frames removed");
    Ok(())
}

/// Returns the key this machine seals kept frames with.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when there is no identity or its secret is not a
/// 32-byte hex value: an agent that has not enrolled has nothing to seal with, and a
/// guess would be a key no other run could reproduce.
fn capture_key(dir: &std::path::Path) -> Result<Option<[u8; 32]>> {
    let identity = match transport::Identity::load(dir) {
        Ok(identity) => identity,
        Err(_) => return Ok(None),
    };
    match capture::seal_key(&identity.secret, &identity.machine_id.to_string()) {
        Some(key) => Ok(Some(key)),
        None => Err(AerieError::Config(
            "the identity secret is not a 32-byte hex value, so a frame cannot be sealed"
                .to_owned(),
        )),
    }
}

/// Opens one kept frame and writes the PNG to standard output or a file.
///
/// The command is the only way back to a frame: `--keep` seals it and nothing else on
/// this machine holds the key. The audit row records that it was opened and which
/// frame, never the pixels.
fn agent_capture_show(
    config_path: Option<&std::path::Path>,
    frame: &str,
    out: Option<&std::path::Path>,
) -> Result<()> {
    let config = AgentConfig::load(config_path)?;
    config.validate()?;
    let dir = data_dir(&config)?;
    let key = capture_key(&dir)?.ok_or_else(|| {
        AerieError::Config(
            "there is no machine identity, so a sealed frame cannot be opened here".to_owned(),
        )
    })?;
    let name = frame.trim();
    if name.is_empty()
        || name.contains(['/', '\\'])
        || name.contains("..")
        || name.contains(['\n', '\r'])
    {
        return Err(AerieError::Invalid(format!(
            "{name} is not a frame identifier"
        )));
    }
    let path = dir
        .join("captures")
        .join(format!("{name}.{}", capture::SEALED_EXTENSION));
    let sealed = std::fs::read(&path)
        .map_err(|e| AerieError::NotFound(format!("frame {name} in {}: {e}", path.display())))?;
    let png = capture::open(&key, &sealed)?;
    if let Some(out) = out {
        std::fs::write(out, &png)
            .map_err(|e| AerieError::Storage(format!("write {}: {e}", out.display())))?;
        println!("{}", out.display());
    } else {
        use std::io::Write as _;
        std::io::stdout()
            .write_all(&png)
            .map_err(|e| AerieError::Storage(format!("write the frame: {e}")))?;
    }
    if let Ok(store) = runtime()?.block_on(aerie_store::Store::open(&dir.join("aerie.db"))) {
        let detail = serde_json::json!({ "sha256": name, "bytes": png.len() });
        if let Err(error) = runtime()?.block_on(aerie_store::append_audit(
            store.pool(),
            None,
            None,
            "capture.exported",
            &detail,
        )) {
            tracing::warn!(%error, "the audit row for a capture export failed");
        }
        runtime()?.block_on(store.close());
    }
    Ok(())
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
    use super::*;
    use crate::config::AgentConfig;

    #[test]
    fn the_clipboard_and_input_are_off_until_the_config_allows_them() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("agent.json");
        // The path is written as JSON, not as text: a Windows path is full of
        // backslashes and half of them are escape sequences.
        let write = |path: &std::path::Path, value: serde_json::Value| {
            std::fs::write(path, value.to_string()).unwrap();
        };
        write(
            &config,
            serde_json::json!({
                "hub_url": "ws://127.0.0.1:1",
                "data_dir": dir.path().join("data").display().to_string(),
            }),
        );
        let loaded = AgentConfig::load(Some(&config)).unwrap();
        let error = clipboard_allowed(&loaded).unwrap_err();
        assert!(error.to_string().contains("clients.clipboard"), "{error}");
        let error = input_allowed(&loaded).unwrap_err();
        assert!(error.to_string().contains("clients.input"), "{error}");
        // The flags are what the decision reads, and nothing else.
        write(
            &config,
            serde_json::json!({
                "hub_url": "ws://127.0.0.1:1",
                "data_dir": dir.path().join("data").display().to_string(),
                "clients": {"input": true, "clipboard": true},
            }),
        );
        let loaded = AgentConfig::load(Some(&config)).unwrap();
        clipboard_allowed(&loaded).unwrap();
        input_allowed(&loaded).unwrap();
    }

    #[test]
    fn a_wayland_session_uses_the_portal_and_an_x11_one_does_not() {
        assert_eq!(
            backend_for(capture::Target::Screen, false).unwrap(),
            Backend::X11(capture::Target::Screen)
        );
        assert_eq!(
            backend_for(capture::Target::Window(7), false).unwrap(),
            Backend::X11(capture::Target::Window(7))
        );
        // The session decides, not `DISPLAY`: Xwayland has a root window that holds the
        // X11 clients only, and a frame missing the native windows is worse than none.
        assert_eq!(
            backend_for(capture::Target::Screen, true).unwrap(),
            Backend::Portal { interactive: false }
        );
        assert_eq!(
            backend_for(capture::Target::Active, true).unwrap(),
            Backend::Portal { interactive: true }
        );
        let error = backend_for(capture::Target::Window(7), true).unwrap_err();
        assert!(error.to_string().contains("--window active"), "{error}");
    }

    #[test]
    fn the_config_type_is_shared() {
        let config = AgentConfig::default();
        assert!(config.allowed_roots.is_empty());
    }

    #[test]
    fn the_hold_command_names_its_decision() {
        let cli = Cli::parse_from(["aerie-agent", "hold", "resume", "--job-id", "job-7"]);
        let Command::Hold { action } = cli.command else {
            panic!("the hold command did not parse as a hold");
        };
        assert!(
            matches!(&action, HoldAction::Resume { job_id } if job_id == "job-7"),
            "{action:?}"
        );
        let cli = Cli::parse_from(["aerie-agent", "hold", "release", "--job-id", "job-7"]);
        let Command::Hold { action } = cli.command else {
            panic!("the hold command did not parse as a hold");
        };
        assert!(
            matches!(&action, HoldAction::Release { job_id } if job_id == "job-7"),
            "{action:?}"
        );
    }
}
