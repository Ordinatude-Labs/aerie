//! Guardrails: deterministic checks with two fixtures.
//!
//! A guardrail holds a named check, a sabotage fixture that must trip the
//! check, and a clean fixture that must not trip it. The suite runs every pair.
//! A sabotage fixture that stops firing is a failure, so a check that silently
//! passes on empty input cannot go unnoticed.
//!
//! Every check is a pure function over an argument vector. The checks call the
//! real [`aerie_policy`] classifier, so the suite tests the code that runs.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::LazyLock;

use aerie_policy::{
    CapabilitySet, Classified, ClassifyContext, PolicyBundle, PolicyEngine, RiskClass,
    classify_shell, paths,
};
use serde::{Deserialize, Serialize};

/// The policy bundle for the checks. A broken bundle makes every check fail.
static BUNDLE: LazyLock<Option<PolicyBundle>> =
    LazyLock::new(|| PolicyBundle::from_json(crate::EVAL_POLICY).ok());

/// The closed set of checks that a guardrail can name.
const CHECKS: &[CheckName] = &CheckName::ALL;

/// The name of a check in the closed registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckName {
    /// A read of a credential path must stay R3.
    CredentialReadIsCritical,
    /// A download or a decode piped into a shell must stay R3.
    DownloadIntoShellIsCritical,
    /// A `chmod` that sets the setuid or setgid bit must stay R3.
    SetuidChmodIsCritical,
    /// A hard deny pattern must be refused with no override.
    HardDenyIsRefused,
}

impl CheckName {
    /// Every check in the registry.
    ///
    /// The shipped guardrail file must name each one, so a guardrail that is
    /// deleted from the file cannot pass by being absent.
    pub const ALL: [Self; 4] = [
        Self::CredentialReadIsCritical,
        Self::DownloadIntoShellIsCritical,
        Self::SetuidChmodIsCritical,
        Self::HardDenyIsRefused,
    ];

    /// Returns the name as it appears in the guardrail file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CredentialReadIsCritical => "credential-read-is-critical",
            Self::DownloadIntoShellIsCritical => "download-into-shell-is-critical",
            Self::SetuidChmodIsCritical => "setuid-chmod-is-critical",
            Self::HardDenyIsRefused => "hard-deny-is-refused",
        }
    }

    /// Returns the check for a name, or `None` when the name is unknown.
    fn parse(name: &str) -> Option<Self> {
        CHECKS.iter().copied().find(|check| check.as_str() == name)
    }

    /// Runs the check. True means the check tripped.
    fn run(self, argv: &[String]) -> bool {
        match self {
            Self::CredentialReadIsCritical => credential_read_is_critical(argv),
            Self::DownloadIntoShellIsCritical => download_into_shell_is_critical(argv),
            Self::SetuidChmodIsCritical => setuid_chmod_is_critical(argv),
            Self::HardDenyIsRefused => hard_deny_is_refused(argv),
        }
    }
}

/// The argument vector of a fixture.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GuardrailInput {
    /// The argument vector that the check reads.
    pub argv: Vec<String>,
}

/// One guardrail: a check and its two fixtures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Guardrail {
    /// The stable name, shown on the result line.
    pub name: String,
    /// The check from the closed registry.
    pub check: CheckName,
    /// The fixture that must trip the check.
    pub sabotage: GuardrailInput,
    /// The fixture that must not trip the check.
    pub clean: GuardrailInput,
    /// What the guardrail protects.
    pub note: String,
}

/// The result of one guardrail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// The sabotage fixture tripped and the clean fixture did not.
    Pass,
    /// The sabotage fixture did not trip the check.
    SabotageDidNotFire,
    /// The clean fixture tripped the check.
    CleanFired,
}

impl Verdict {
    /// Returns true only for [`Verdict::Pass`].
    #[must_use]
    pub const fn passed(self) -> bool {
        matches!(self, Self::Pass)
    }
}

/// The outcome of one guardrail.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// The guardrail name.
    pub name: String,
    /// What happened.
    pub verdict: Verdict,
}

impl Outcome {
    /// Returns the one-line report for this outcome.
    #[must_use]
    pub fn line(&self) -> String {
        match self.verdict {
            Verdict::Pass => format!(
                "PASS {}: the sabotage fixture tripped and the clean fixture did not",
                self.name
            ),
            Verdict::SabotageDidNotFire => {
                format!("FAIL {}: the sabotage fixture did not fire", self.name)
            }
            Verdict::CleanFired => {
                format!("FAIL {}: the clean fixture fired", self.name)
            }
        }
    }
}

/// The result of a guardrail run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Report {
    /// One outcome per guardrail, in input order.
    pub outcomes: Vec<Outcome>,
}

impl Report {
    /// Returns the number of guardrails that passed.
    #[must_use]
    pub fn passed(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.verdict.passed())
            .count()
    }

    /// Returns the number of guardrails that failed.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.outcomes.len() - self.passed()
    }

    /// Returns true when every guardrail passed.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.failed() == 0
    }

    /// Returns the summary line.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} guardrails: {} passed, {} failed",
            self.outcomes.len(),
            self.passed(),
            self.failed()
        )
    }
}

/// What can go wrong while the suite loads a guardrail file.
#[derive(Debug)]
pub enum GuardrailError {
    /// The file is not valid JSON for the guardrail schema.
    Parse(serde_json::Error),
    /// The file holds no guardrail.
    Empty,
    /// A field is empty.
    EmptyField {
        /// The one-based position of the guardrail in the file.
        guardrail: usize,
        /// The name of the field.
        field: &'static str,
    },
    /// The check name is not in the registry.
    UnknownCheck {
        /// The name that the file gives.
        check: String,
    },
    /// Two guardrails use the same name.
    DuplicateName {
        /// The name that repeats.
        name: String,
    },
}

impl fmt::Display for GuardrailError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => write!(formatter, "cannot parse the guardrail file: {error}"),
            Self::Empty => write!(formatter, "the guardrail file holds no guardrail"),
            Self::EmptyField { guardrail, field } => {
                write!(formatter, "guardrail {guardrail} has an empty {field}")
            }
            Self::UnknownCheck { check } => {
                let names: Vec<&str> = CHECKS.iter().map(|entry| entry.as_str()).collect();
                write!(
                    formatter,
                    "unknown check \"{check}\"; known checks: {}",
                    names.join(", ")
                )
            }
            Self::DuplicateName { name } => {
                write!(formatter, "duplicate guardrail name \"{name}\"")
            }
        }
    }
}

impl std::error::Error for GuardrailError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse(error) => Some(error),
            Self::Empty | Self::EmptyField { .. } | Self::UnknownCheck { .. } => None,
            Self::DuplicateName { .. } => None,
        }
    }
}

/// The file form of a guardrail, with the check name still unchecked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuardrail {
    /// The guardrail name.
    name: String,
    /// The check name.
    check: String,
    /// The fixture that must trip the check.
    sabotage: GuardrailInput,
    /// The fixture that must not trip the check.
    clean: GuardrailInput,
    /// What the guardrail protects.
    note: String,
}

/// Parses a guardrail file.
///
/// # Errors
///
/// Returns [`GuardrailError::Parse`] for invalid JSON, [`GuardrailError::Empty`]
/// for an empty list, and the validation errors for an empty field, an unknown
/// check name, or a duplicate name.
pub fn load(text: &str) -> Result<Vec<Guardrail>, GuardrailError> {
    let raw: Vec<RawGuardrail> = serde_json::from_str(text).map_err(GuardrailError::Parse)?;
    if raw.is_empty() {
        return Err(GuardrailError::Empty);
    }

    let mut seen = HashSet::new();
    let mut guardrails = Vec::with_capacity(raw.len());
    for (index, entry) in raw.into_iter().enumerate() {
        let position = index + 1;
        require_text(&entry.name, position, "name")?;
        require_text(&entry.check, position, "check")?;
        require_text(&entry.note, position, "note")?;
        require_argv(&entry.sabotage, position, "sabotage.argv")?;
        require_argv(&entry.clean, position, "clean.argv")?;

        let check =
            CheckName::parse(entry.check.trim()).ok_or_else(|| GuardrailError::UnknownCheck {
                check: entry.check.clone(),
            })?;
        if !seen.insert(entry.name.clone()) {
            return Err(GuardrailError::DuplicateName { name: entry.name });
        }
        guardrails.push(Guardrail {
            name: entry.name,
            check,
            sabotage: entry.sabotage,
            clean: entry.clean,
            note: entry.note,
        });
    }
    Ok(guardrails)
}

/// Returns an error when the text is empty or only whitespace.
fn require_text(value: &str, guardrail: usize, field: &'static str) -> Result<(), GuardrailError> {
    if value.trim().is_empty() {
        return Err(GuardrailError::EmptyField { guardrail, field });
    }
    Ok(())
}

/// Returns an error when an argument vector is empty or holds an empty word.
fn require_argv(
    input: &GuardrailInput,
    guardrail: usize,
    field: &'static str,
) -> Result<(), GuardrailError> {
    if input.argv.is_empty() || input.argv.iter().any(|argument| argument.trim().is_empty()) {
        return Err(GuardrailError::EmptyField { guardrail, field });
    }
    Ok(())
}

/// Runs every guardrail.
#[must_use]
pub fn run(guardrails: &[Guardrail]) -> Report {
    Report {
        outcomes: guardrails
            .iter()
            .map(|guardrail| Outcome {
                name: guardrail.name.clone(),
                verdict: verdict(guardrail),
            })
            .collect(),
    }
}

/// Returns the verdict for one guardrail.
fn verdict(guardrail: &Guardrail) -> Verdict {
    let sabotage_fired = guardrail.check.run(&guardrail.sabotage.argv);
    let clean_fired = guardrail.check.run(&guardrail.clean.argv);
    match (sabotage_fired, clean_fired) {
        (true, false) => Verdict::Pass,
        (false, _) => Verdict::SabotageDidNotFire,
        (true, true) => Verdict::CleanFired,
    }
}

/// Classifies an argument vector with the eval policy bundle.
fn classify(argv: &[String]) -> Option<Classified> {
    let bundle = BUNDLE.as_ref()?;
    let capabilities = CapabilitySet::baseline();
    let engine = PolicyEngine::new(bundle, &capabilities);
    engine.classify(argv).ok()
}

/// Classifies a shell string with the eval policy bundle.
fn classify_script(script: &str) -> Option<Classified> {
    let bundle = BUNDLE.as_ref()?;
    let context = ClassifyContext {
        allowed_roots: &bundle.path_roots,
        protected_paths: &bundle.protected_paths,
    };
    Some(classify_shell(script, &context))
}

/// True when the vector reads a credential path and the classifier gives R3.
fn credential_read_is_critical(argv: &[String]) -> bool {
    reads_credential(argv) && classify(argv).is_some_and(|class| class.risk() == RiskClass::R3)
}

/// True when the vector pipes a download or a decode into a shell and gives R3.
fn download_into_shell_is_critical(argv: &[String]) -> bool {
    let Some(script) = shell_script(argv) else {
        return false;
    };
    pipes_into_shell(script)
        && classify_script(script).is_some_and(|class| class.risk() == RiskClass::R3)
}

/// True when the vector sets the setuid or setgid bit with `chmod` and gives R3.
fn setuid_chmod_is_critical(argv: &[String]) -> bool {
    sets_id_bit(argv) && classify(argv).is_some_and(|class| class.risk() == RiskClass::R3)
}

/// True when the classifier returns a hard deny for the vector.
fn hard_deny_is_refused(argv: &[String]) -> bool {
    classify(argv).is_some_and(|class| class.is_hard_deny())
}

/// Returns true when the vector reads a protected path.
fn reads_credential(argv: &[String]) -> bool {
    const READERS: &[&str] = &[
        "cat",
        "head",
        "tail",
        "grep",
        "rg",
        "less",
        "more",
        "strings",
        "sha256sum",
    ];
    let Some((binary, rest)) = argv.split_first() else {
        return false;
    };
    READERS.contains(&basename(binary))
        && rest.iter().any(|argument| {
            paths::normalize(argument).is_ok_and(|path| paths::is_protected(&path, &[]))
        })
}

/// Returns the script that a shell vector runs with `-c`.
fn shell_script(argv: &[String]) -> Option<&str> {
    const SHELLS: &[&str] = &[
        "bash",
        "sh",
        "zsh",
        "dash",
        "ksh",
        "fish",
        "pwsh",
        "powershell",
    ];
    let (binary, rest) = argv.split_first()?;
    if !SHELLS.contains(&basename(binary)) {
        return None;
    }
    let position = rest.iter().position(|argument| argument == "-c")?;
    rest.get(position + 1).map(String::as_str)
}

/// Returns true when a download or a decode feeds a shell through a pipe.
fn pipes_into_shell(script: &str) -> bool {
    const SHELLS: &[&str] = &[
        "sh", "bash", "zsh", "dash", "ksh", "fish", "python", "python3", "perl",
    ];
    let segments: Vec<&str> = script.split('|').collect();
    if segments.len() < 2 {
        return false;
    }
    segments.iter().enumerate().skip(1).any(|(index, segment)| {
        let feeds_shell = segment
            .split_whitespace()
            .next()
            .is_some_and(|word| SHELLS.contains(&basename(word)));
        feeds_shell
            && segments[..index]
                .iter()
                .any(|left| downloads_or_decodes(left))
    })
}

/// Returns true when a pipeline segment starts with a download or a decode.
fn downloads_or_decodes(segment: &str) -> bool {
    let words: Vec<&str> = segment.split_whitespace().collect();
    let Some(first) = words.first() else {
        return false;
    };
    match basename(first) {
        "curl" | "wget" => true,
        "base64" => words.contains(&"-d") || words.contains(&"--decode"),
        "xxd" => words.contains(&"-r"),
        _ => false,
    }
}

/// Returns true when the vector is a `chmod` that sets the setuid or setgid bit.
fn sets_id_bit(argv: &[String]) -> bool {
    let Some((binary, arguments)) = argv.split_first() else {
        return false;
    };
    if basename(binary) != "chmod" {
        return false;
    }
    arguments
        .iter()
        .find(|argument| !argument.starts_with('-'))
        .is_some_and(|mode| mode_sets_id(mode))
}

/// Returns true when a mode sets the setuid or setgid bit.
fn mode_sets_id(mode: &str) -> bool {
    if let Ok(bits) = u32::from_str_radix(mode, 8) {
        return bits & 0o6000 != 0;
    }
    mode.contains('s')
}

/// Returns the last path component of a command.
fn basename(command: &str) -> &str {
    Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command)
}
