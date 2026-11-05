//! Consent for a capture kind, recorded on the machine that captures.
//!
//! A capture is the one action that reads the screen, the microphone, the camera, or the
//! keyboard without the person having to type anything. The threat model's decision is that
//! nothing is kept by default and that keeping one is an explicit act; this module is the
//! other half of that decision: *taking* one is an explicit act too, and it is recorded
//! before the frame is read.
//!
//! # Why the record is local
//!
//! The consent lives in the agent's data directory, because that is where the capture
//! happens and where the person is. A hub-side consent would have to travel over the session
//! before every frame, and a machine that is offline, or whose hub is down, would then either
//! capture anyway or fail at the moment somebody needed it. The record names the account that
//! granted it, the time, and the expiry, and it is written by the command the person runs on
//! that machine.
//!
//! # The record is not the question
//!
//! A consent is a standing permission: "screen capture for the next twenty-four hours". The
//! decision that made the banner exist (owner, 2026-11-02) put a second thing beside it — a
//! confirmation, per act, from the person at the machine. A standing permission that is never
//! asked about again is how a capture becomes invisible: the record is granted once, and three
//! weeks later something reads the screen and the only trace is a line in a terminal somebody is
//! not looking at.
//!
//! So [`confirm`] asks, on the terminal that ran the command, and the answer is `yes` or it is a
//! refusal. It does not replace the consent and the consent does not replace it: one is the
//! permission and the other is the moment. With no terminal to ask — a cron job, a service, a
//! script — the question cannot be put to anybody, and the capture proceeds only when `--yes` was
//! given, which is a person saying so in advance and is recorded as such.
//!
//! # One kind at a time
//!
//! A consent to read the screen is not a consent to read the microphone. Each kind is its own
//! record, and a capture refuses without the record that names it, with a sentence that says
//! which command grants it.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// The longest consent a single command may grant, in hours.
///
/// Thirty days. A consent longer than that is a policy decision somebody should make
/// deliberately, and a year-long record written by a script is exactly the kind of standing
/// permission this record exists to prevent.
pub const MAX_HOURS: u64 = 24 * 30;

/// What one capture reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The screen, or one window.
    Screen,
    /// The microphone.
    Audio,
    /// The camera.
    Video,
    /// The clipboard.
    Clipboard,
    /// The keyboard and pointer.
    Input,
}

impl Kind {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Clipboard => "clipboard",
            Self::Input => "input",
        }
    }

    /// Reads a kind.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for anything outside the set.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "screen" => Ok(Self::Screen),
            "audio" => Ok(Self::Audio),
            "video" => Ok(Self::Video),
            "clipboard" => Ok(Self::Clipboard),
            "input" => Ok(Self::Input),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a capture kind; use screen, audio, video, clipboard, or input"
            ))),
        }
    }

    /// Returns the command that grants this kind.
    #[must_use]
    pub fn grant_command(self) -> String {
        format!("aerie-agent consent --kind {} --hours 24", self.as_str())
    }
}

/// One recorded consent.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Consent {
    /// The kind it covers.
    pub kind: String,
    /// The account that granted it.
    pub account: String,
    /// When it was granted, in Unix seconds.
    pub granted_at: i64,
    /// When it stops applying, in Unix seconds.
    pub expires_at: i64,
}

impl Consent {
    /// True when the record still applies at `now`.
    #[must_use]
    pub const fn live(&self, now: i64) -> bool {
        now < self.expires_at
    }
}

/// How the person at the machine said yes to one capture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirmation {
    /// They typed it at the terminal that ran the command.
    Terminal,
    /// They passed `--yes`, because there was no terminal to ask.
    Flag,
}

impl Confirmation {
    /// Returns the stored name, which is what the audit row holds.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Flag => "flag",
        }
    }
}

/// How long the question waits for an answer.
pub const CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Reads one answer and says whether it is a yes.
///
/// The answer is exactly `yes`, in any case and with the line ending removed. Everything else is a
/// no: `y`, a blank line, an end of file, and a word that means "not now". A confirmation that
/// accepted `y` would be a confirmation that a stray keystroke can pass.
#[must_use]
pub fn is_yes(answer: &str) -> bool {
    answer.trim().eq_ignore_ascii_case("yes")
}

/// Asks the person at the machine, on `input`, and reads the answer from `input`.
///
/// This is the whole of the question, split from the terminal so a test can ask it with a pipe.
/// The caller writes the question to the terminal first; this reads one line and judges it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the answer is not `yes`, with the sentence that says
/// what would have been accepted.
pub fn read_confirmation(input: &mut impl std::io::BufRead, kind: Kind) -> Result<Confirmation> {
    let mut answer = String::new();
    let read = input.read_line(&mut answer);
    if read.is_err() || !is_yes(&answer) {
        return Err(AerieError::PolicyDenied(format!(
            "the {} capture was not confirmed; it reads nothing until somebody types `yes`",
            kind.as_str()
        )));
    }
    Ok(Confirmation::Terminal)
}

/// Asks the person at the machine, when there is a terminal to ask on.
///
/// Returns [`Confirmation::Flag`] without asking when `yes` was given, and
/// [`Confirmation::Terminal`] when somebody typed it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the question cannot be put to a person — no
/// controlling terminal, or no answer within [`CONFIRM_TIMEOUT`] — and when the answer is not
/// `yes`.
pub fn confirm(kind: Kind, account: &str, consent: &Consent, yes: bool) -> Result<Confirmation> {
    if yes {
        return Ok(Confirmation::Flag);
    }
    // `/dev/tty` and not standard input: a capture whose output is piped still has a person at
    // the terminal that ran it, and that person is who this question is for.
    let terminal = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty");
    let mut terminal = match terminal {
        Ok(terminal) => terminal,
        Err(error) => {
            return Err(AerieError::PolicyDenied(format!(
                "the {} capture for {} needs a confirmation and this command has no terminal to \
                 ask on ({error}); run it with `--yes` when there is nobody to ask",
                kind.as_str(),
                account
            )));
        }
    };
    use std::io::Write as _;
    let question = format!(
        "Aerie is about to read the {} for {}. The consent runs until {}.\n\
         Type `yes` to allow it; anything else refuses it. {} seconds.\n> ",
        kind.as_str(),
        account,
        consent.expires_at,
        CONFIRM_TIMEOUT.as_secs()
    );
    let _ = terminal.write_all(question.as_bytes());
    let _ = terminal.flush();

    // The read happens on its own thread so an unanswered question ends in a refusal instead of a
    // command that waits for a person who has walked away.
    let (sender, receiver) = std::sync::mpsc::channel::<Result<Confirmation>>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(&terminal);
        let _ = sender.send(read_confirmation(&mut reader, kind));
    });
    match receiver.recv_timeout(CONFIRM_TIMEOUT) {
        Ok(answer) => answer,
        Err(_) => Err(AerieError::PolicyDenied(format!(
            "the {} capture was not confirmed within {} seconds, so it reads nothing",
            kind.as_str(),
            CONFIRM_TIMEOUT.as_secs()
        ))),
    }
}

/// Returns the account this agent runs as.
///
/// A consent that named nobody would be a record of a decision no person made, so the name
/// comes from the operating system rather than from an argument. When it cannot be read the
/// value says so instead of inventing one.
#[must_use]
pub fn account() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// Returns the path of the consent record for one data directory.
#[must_use]
pub fn path(dir: &Path) -> PathBuf {
    dir.join("capture-consent.json")
}

/// Reads the whole record, which holds one entry per kind.
fn read(dir: &Path) -> Result<Vec<Consent>> {
    let file = path(dir);
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", file.display())))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&text).map_err(|e| {
        AerieError::Storage(format!("{} is not a consent record: {e}", file.display()))
    })
}

/// Writes the whole record, with the file readable by its owner and nobody else.
fn write(dir: &Path, consents: &[Consent]) -> Result<()> {
    std::fs::create_dir_all(dir)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", dir.display())))?;
    let text = serde_json::to_string_pretty(consents)
        .map_err(|e| AerieError::Storage(format!("write the consent record: {e}")))?;
    let file = path(dir);
    std::fs::write(&file, text)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", file.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&file, mode)
            .map_err(|e| AerieError::Storage(format!("set the mode of {}: {e}", file.display())))?;
    }
    Ok(())
}

/// Records consent for one kind and returns the record.
///
/// Granting a kind that already has a live record replaces it: a person who grants twenty-four
/// hours after granting an hour means twenty-four hours from now.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a lifetime of zero or above [`MAX_HOURS`], and
/// [`AerieError::Storage`] when the record cannot be written.
pub fn grant(dir: &Path, kind: Kind, hours: u64, account: &str, now: i64) -> Result<Consent> {
    if hours == 0 {
        return Err(AerieError::Invalid(
            "a consent of zero hours allows nothing; leave it out instead".to_owned(),
        ));
    }
    if hours > MAX_HOURS {
        return Err(AerieError::Invalid(format!(
            "a consent of {hours} hours is longer than the {MAX_HOURS} this command grants"
        )));
    }
    let account = account.trim();
    if account.is_empty() {
        return Err(AerieError::Invalid(
            "a consent names the account that granted it".to_owned(),
        ));
    }
    let hours = i64::try_from(hours)
        .map_err(|e| AerieError::Invalid(format!("{hours} hours is not a duration: {e}")))?;
    let record = Consent {
        kind: kind.as_str().to_owned(),
        account: account.to_owned(),
        granted_at: now,
        expires_at: now.saturating_add(hours.saturating_mul(3600)),
    };
    let mut consents = read(dir)?;
    consents.retain(|existing| existing.kind != record.kind);
    consents.push(record.clone());
    write(dir, &consents)?;
    Ok(record)
}

/// Removes the consent for one kind, and returns whether there was one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the record cannot be read or written.
pub fn revoke(dir: &Path, kind: Kind) -> Result<bool> {
    let mut consents = read(dir)?;
    let before = consents.len();
    consents.retain(|existing| existing.kind != kind.as_str());
    if consents.len() == before {
        return Ok(false);
    }
    write(dir, &consents)?;
    Ok(true)
}

/// Returns the live consent for one kind, when there is one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the record cannot be read.
pub fn live(dir: &Path, kind: Kind, now: i64) -> Result<Option<Consent>> {
    let consents = read(dir)?;
    Ok(consents
        .into_iter()
        .find(|consent| consent.kind == kind.as_str() && consent.live(now)))
}

/// Returns the live consent for one kind, or the refusal that says which command grants it.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when there is no live consent for this kind, with the
/// command that records one, and [`AerieError::Storage`] when the record cannot be read.
pub fn require(dir: &Path, kind: Kind, now: i64) -> Result<Consent> {
    if let Some(consent) = live(dir, kind, now)? {
        return Ok(consent);
    }
    let expired = read(dir)?
        .into_iter()
        .any(|consent| consent.kind == kind.as_str() && !consent.live(now));
    let reason = if expired {
        format!(
            "the consent for {} capture on this machine has expired; run `{}`",
            kind.as_str(),
            kind.grant_command()
        )
    } else {
        format!(
            "{} capture needs a recorded consent on this machine; run `{}`",
            kind.as_str(),
            kind.grant_command()
        )
    };
    Err(AerieError::PolicyDenied(reason))
}

/// Returns every consent on file, live or not, oldest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the record cannot be read.
pub fn list(dir: &Path) -> Result<Vec<Consent>> {
    let mut consents = read(dir)?;
    consents.sort_by(|a, b| a.kind.cmp(&b.kind));
    Ok(consents)
}

/// Writes the line that says a capture is happening, and the record that a running agent reads.
///
/// A capture that nobody can see happening is the thing this line exists to prevent, so it is
/// written before the frame is read and it names the kind, the account, and when the consent
/// runs out. The same three facts go into the record beside it, because the person at the machine
/// is not the only person who needs to know: `capture state` is what the interface shows as a
/// banner for a machine that is capturing ([`crate::capture_state`]).
///
/// A failure to write the record is reported and does not stop the capture. The person at the
/// machine has been told, the consent is on file, and the audit row still records what was read —
/// losing the announcement to a read-only data directory is worth a warning, not a refusal that
/// would make the capture look like a policy denial.
pub fn announce(dir: &Path, kind: Kind, consent: &Consent) {
    // The time is printed as the Unix second it is, because this crate carries no calendar
    // and a timestamp is what the audit row beside it holds.
    eprintln!(
        "capture in progress: {} for {}, consent until {}",
        kind.as_str(),
        consent.account,
        consent.expires_at
    );
    let now = aerie_core::now_unix();
    if let Err(error) = crate::capture_state::record(
        dir,
        kind.as_str(),
        &consent.account,
        now,
        consent.expires_at,
    ) {
        tracing::warn!(%error, "the capture state record could not be written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_is_a_yes() {
        // A confirmation that accepted `y` would be one a stray keystroke passes. `yes` in any
        // case and with the line ending is the whole of the vocabulary.
        for accepted in ["yes", "YES", "Yes", " yes\n", "yes\r\n"] {
            assert!(is_yes(accepted), "{accepted:?} must be a yes");
        }
        for refused in ["", "\n", "y", "ye", "yes please", "no", "YES!", "yes no"] {
            assert!(!is_yes(refused), "{refused:?} must not be a yes");
        }
    }

    #[test]
    fn an_answer_that_is_not_yes_refuses_the_capture_and_names_what_was_wanted() {
        let mut input = std::io::BufReader::new(&b"no\n"[..]);
        let refused = read_confirmation(&mut input, Kind::Screen).unwrap_err();
        assert_eq!(refused.code(), "policy_denied", "{}", refused.message());
        assert!(refused.message().contains("not confirmed"), "{refused}");

        let mut input = std::io::BufReader::new(&b""[..]);
        let refused = read_confirmation(&mut input, Kind::Audio).unwrap_err();
        assert_eq!(refused.code(), "policy_denied", "{}", refused.message());
    }

    #[test]
    fn a_typed_yes_confirms_the_capture() {
        let mut input = std::io::BufReader::new(&b"yes\n"[..]);
        assert_eq!(
            read_confirmation(&mut input, Kind::Screen).unwrap(),
            Confirmation::Terminal
        );
    }

    #[test]
    fn the_flag_confirms_without_a_terminal_and_says_so() {
        // A cron job has nobody to ask, so the flag is a person saying so in advance, and the
        // audit has to be able to tell the two apart.
        let consent = Consent {
            kind: "screen".to_owned(),
            account: "ryan".to_owned(),
            granted_at: 0,
            expires_at: 3_600,
        };
        assert_eq!(
            confirm(Kind::Screen, "ryan", &consent, true).unwrap(),
            Confirmation::Flag
        );
        assert_eq!(Confirmation::Flag.as_str(), "flag");
        assert_eq!(Confirmation::Terminal.as_str(), "terminal");
    }

    #[test]
    fn a_consent_applies_to_its_own_kind_and_not_to_another() {
        let dir = tempfile::tempdir().unwrap();
        grant(dir.path(), Kind::Screen, 1, "owner", 1_000).unwrap();
        assert!(live(dir.path(), Kind::Screen, 1_000).unwrap().is_some());
        assert!(
            live(dir.path(), Kind::Audio, 1_000).unwrap().is_none(),
            "a consent for the screen unlocked the microphone"
        );
        require_fails(dir.path(), Kind::Audio, 1_000, "needs a recorded consent");
    }

    fn require_fails(dir: &Path, kind: Kind, now: i64, expected: &str) {
        let refused = require(dir, kind, now).expect_err("a capture without consent was allowed");
        assert_eq!(refused.code(), "policy_denied", "{}", refused.message());
        assert!(
            refused.message().contains(expected),
            "the refusal says something else: {}",
            refused.message()
        );
        assert!(
            refused.message().contains(&kind.grant_command()),
            "the refusal does not name the command: {}",
            refused.message()
        );
    }

    #[test]
    fn an_expired_consent_is_refused_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let record = grant(dir.path(), Kind::Video, 1, "owner", 1_000).unwrap();
        let after = record.expires_at + 1;
        assert!(live(dir.path(), Kind::Video, after).unwrap().is_none());
        require_fails(dir.path(), Kind::Video, after, "has expired");
    }

    #[test]
    fn a_consent_is_bounded_and_named() {
        let dir = tempfile::tempdir().unwrap();
        assert!(grant(dir.path(), Kind::Screen, 0, "owner", 1_000).is_err());
        assert!(grant(dir.path(), Kind::Screen, MAX_HOURS + 1, "owner", 1_000).is_err());
        assert!(grant(dir.path(), Kind::Screen, 1, "  ", 1_000).is_err());
        let record = grant(dir.path(), Kind::Screen, 24, "owner", 1_000).unwrap();
        assert_eq!(record.expires_at, 1_000 + 24 * 3600);
        // Re-granting replaces the record rather than adding a second one.
        grant(dir.path(), Kind::Screen, 2, "owner", 2_000).unwrap();
        let all = list(dir.path()).unwrap();
        assert_eq!(all.len(), 1, "a second consent was added for one kind");
        assert_eq!(all[0].expires_at, 2_000 + 2 * 3600);
    }

    #[test]
    fn a_revoked_consent_is_gone_and_revoking_twice_says_so() {
        let dir = tempfile::tempdir().unwrap();
        grant(dir.path(), Kind::Clipboard, 1, "owner", 1_000).unwrap();
        assert!(revoke(dir.path(), Kind::Clipboard).unwrap());
        assert!(!revoke(dir.path(), Kind::Clipboard).unwrap());
        require_fails(
            dir.path(),
            Kind::Clipboard,
            1_000,
            "needs a recorded consent",
        );
    }

    #[test]
    fn the_record_is_readable_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        grant(dir.path(), Kind::Input, 1, "owner", 1_000).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the consent record is readable by others"
            );
        }
        // And it is not empty or a stub: the account and the kind are in it.
        let text = std::fs::read_to_string(path(dir.path())).unwrap();
        assert!(text.contains("\"owner\""));
        assert!(text.contains("\"input\""));
    }
}
