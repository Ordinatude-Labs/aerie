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
    /// Write a release key pair. The secret key goes to the path you give, and
    /// it must not exist.
    Keygen {
        /// The directory for `aerie-release.key` and `aerie-release.pub`.
        #[arg(long, default_value = ".")]
        out: std::path::PathBuf,
    },
    /// Sign a checksum file, so an operator can check where it came from.
    Sign {
        /// The checksum file.
        #[arg(long, default_value = "SHA256SUMS")]
        sums: std::path::PathBuf,
        /// The secret key file.
        #[arg(long)]
        key: std::path::PathBuf,
    },
    /// Check a downloaded artefact against a checksum file.
    Verify {
        /// The file to check.
        file: std::path::PathBuf,
        /// The checksum file, in the `sha256sum` form.
        #[arg(long, default_value = "SHA256SUMS")]
        sums: std::path::PathBuf,
        /// The detached signature over the checksum file. Without it the hash
        /// proves only that the download is not corrupt.
        #[arg(long)]
        signature: Option<std::path::PathBuf>,
        /// The release public key, in hex, or a file that holds it. Required
        /// with --signature.
        #[arg(long)]
        public_key: Option<std::path::PathBuf>,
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

/// Writes a release key pair, and never over a file that exists.
fn keygen(out: &std::path::Path) -> aerie_core::Result<()> {
    let secret_path = out.join("aerie-release.key");
    let public_path = out.join("aerie-release.pub");
    for path in [&secret_path, &public_path] {
        if path.exists() {
            return Err(AerieError::Invalid(format!(
                "{} already exists; a release key is never replaced by accident",
                path.display()
            )));
        }
    }
    let pair = aerie_installer::signature::keygen()?;
    write_private(&secret_path, &format!("{}\n", pair.secret))?;
    std::fs::write(&public_path, format!("{}\n", pair.public))
        .map_err(|e| AerieError::Config(format!("write {}: {e}", public_path.display())))?;
    println!("{}", public_path.display());
    println!(
        "Keep {} offline. Anyone who has it can sign a release.",
        secret_path.display()
    );
    Ok(())
}

/// Signs a checksum file and writes `<sums>.sig`.
fn sign(sums: &std::path::Path, key: &std::path::Path) -> aerie_core::Result<()> {
    let secret = std::fs::read_to_string(key)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", key.display())))?;
    let message = std::fs::read(sums)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", sums.display())))?;
    let signature = aerie_installer::signature::sign_bytes(&message, &secret)?;
    let mut target = sums.as_os_str().to_owned();
    target.push(".sig");
    let target = std::path::PathBuf::from(target);
    std::fs::write(&target, format!("{signature}\n"))
        .map_err(|e| AerieError::Config(format!("write {}: {e}", target.display())))?;
    println!("{}", target.display());
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, text: &str) -> aerie_core::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| AerieError::Config(format!("create {}: {e}", path.display())))?;
    file.write_all(text.as_bytes())
        .map_err(|e| AerieError::Config(format!("write {}: {e}", path.display())))
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, text: &str) -> aerie_core::Result<()> {
    std::fs::write(path, text)
        .map_err(|e| AerieError::Config(format!("write {}: {e}", path.display())))
}

/// Checks a signature, then the hash.
///
/// The order matters: a checksum file that nobody signed can be replaced with
/// the artefact it describes, so the signature is checked before the hash it
/// carries is trusted.
fn verify_artefact(
    file: &std::path::Path,
    sums: &std::path::Path,
    signature: Option<&std::path::Path>,
    public_key: Option<&std::path::Path>,
) -> aerie_core::Result<()> {
    match (signature, public_key) {
        (None, None) => {
            println!("No signature was given, so this checks the download only.");
        }
        (Some(signature), Some(key)) => {
            let text = std::fs::read_to_string(key)
                .map_err(|e| AerieError::Config(format!("read {}: {e}", key.display())))?;
            aerie_installer::signature::verify_file(sums, signature, &text)?;
            println!("{} is signed by the key", sums.display());
        }
        (Some(_), None) => {
            return Err(AerieError::Config(
                "a signature needs the key that signed it; pass --public-key <hex|file>".to_owned(),
            ));
        }
        (None, Some(_)) => {
            return Err(AerieError::Config(
                "a key without a signature checks nothing; pass --signature <file>, or neither"
                    .to_owned(),
            ));
        }
    }
    let verified = aerie_installer::verify::verify(file, sums)?;
    println!("{} matches {}", verified.path.display(), verified.expected);
    Ok(())
}

fn run(cli: Cli) -> aerie_core::Result<()> {
    if let Some(Action::Keygen { out }) = &cli.action {
        return keygen(out);
    }
    if let Some(Action::Sign { sums, key }) = &cli.action {
        return sign(sums, key);
    }
    if let Some(Action::Verify {
        file,
        sums,
        signature,
        public_key,
    }) = &cli.action
    {
        return verify_artefact(file, sums, signature.as_deref(), public_key.as_deref());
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

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    /// Writes an artefact, a checksum file, and a signature over it.
    fn signed(
        dir: &std::path::Path,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let art = dir.join("aerie.deb");
        std::fs::write(&art, b"the artefact").unwrap();
        let digest = aerie_core::hash::sha256_file_hex(&art).unwrap();
        let sums = dir.join("SHA256SUMS");
        std::fs::write(&sums, format!("{digest}  aerie.deb\n")).unwrap();
        let signature = key.sign(&std::fs::read(&sums).unwrap());
        let sig = dir.join("SHA256SUMS.sig");
        std::fs::write(&sig, aerie_core::hash::hex_encode(&signature.to_bytes())).unwrap();
        let pubkey = dir.join("aerie.pub");
        std::fs::write(
            &pubkey,
            aerie_core::hash::hex_encode(key.verifying_key().as_bytes()),
        )
        .unwrap();
        (art, sums, sig, pubkey)
    }

    #[test]
    fn a_signed_artefact_passes_and_a_changed_checksum_fails() {
        let dir = tempfile::tempdir().unwrap();
        let (art, sums, sig, pubkey) = signed(dir.path());
        verify_artefact(&art, &sums, Some(&sig), Some(&pubkey)).unwrap();

        std::fs::write(&sums, "00  aerie.deb\n").unwrap();
        let error = verify_artefact(&art, &sums, Some(&sig), Some(&pubkey)).unwrap_err();
        assert_eq!(error.code(), "integrity");
    }

    #[test]
    fn a_signature_without_a_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (art, sums, sig, _) = signed(dir.path());
        let error = verify_artefact(&art, &sums, Some(&sig), None).unwrap_err();
        assert_eq!(error.code(), "config");
    }

    #[test]
    fn a_key_without_a_signature_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (art, sums, _, pubkey) = signed(dir.path());
        let error = verify_artefact(&art, &sums, None, Some(&pubkey)).unwrap_err();
        assert_eq!(error.code(), "config");
    }
}
