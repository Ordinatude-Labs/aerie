//! Redaction of secrets in text that leaves the machine.
//!
//! The agent redacts job output before it sends anything to the hub. The hub
//! redacts again before it stores or shows the text. Redaction is a safety net,
//! not a permission: it never replaces the protected path list.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

/// The placeholder that replaces a secret.
pub const PLACEHOLDER: &str = "[REDACTED]";

/// Replaces the known secret shapes in text with [`PLACEHOLDER`].
///
/// A caller builds one redactor per process. The struct holds no state; the
/// compiled patterns live in a process-wide initializer.
#[derive(Clone, Copy, Debug, Default)]
pub struct Redactor;

impl Redactor {
    /// Creates a redactor.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Replaces every known secret shape with [`PLACEHOLDER`].
    ///
    /// Returns the input unchanged when no pattern matches, so the common case
    /// does not copy.
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut current = Cow::Borrowed(text);
        for (_, pattern) in compiled_patterns() {
            if pattern.is_match(&current) {
                current = Cow::Owned(pattern.replace_all(&current, PLACEHOLDER).into_owned());
            }
        }
        current
    }

    /// Returns the names of the built-in patterns that compiled.
    #[must_use]
    pub fn pattern_names(&self) -> Vec<&'static str> {
        compiled_patterns().iter().map(|(name, _)| *name).collect()
    }
}

fn compiled_patterns() -> &'static [(&'static str, Regex)] {
    static PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
        builtin_patterns()
            .iter()
            .filter_map(|(name, pattern)| Regex::new(pattern).ok().map(|regex| (*name, regex)))
            .collect()
    });
    PATTERNS.as_slice()
}

/// The patterns cover the credential shapes that appear most often in output.
///
/// The list is deliberately narrow. A wide pattern would redact normal text and
/// hide a real finding from the user.
pub fn builtin_patterns() -> &'static [(&'static str, &'static str)] {
    &[
        ("openai_key", r"\bsk-[A-Za-z0-9_-]{16,}\b"),
        ("anthropic_key", r"\bsk-ant-[A-Za-z0-9_-]{16,}\b"),
        ("github_token", r"\bgh[pousr]_[A-Za-z0-9]{16,}\b"),
        ("github_pat", r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
        ("aws_access_key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("slack_token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b"),
        ("google_api_key", r"\bAIza[0-9A-Za-z_-]{35}\b"),
        (
            "jwt",
            r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        ),
        (
            "private_key_block",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
        ),
        ("bearer_header", r"(?i)\bauthorization\s*:\s*bearer\s+\S+"),
        (
            "assignment",
            r"(?i)\b(?:password|passwd|secret|token|api_key|apikey)\s*[=:]\s*\S{6,}",
        ),
        (
            "connection_url",
            r"(?i)\b[a-z][a-z0-9+.-]*://[^/\s:@]+:[^/\s@]+@[^\s]+",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_pattern_compiles() {
        assert_eq!(compiled_patterns().len(), builtin_patterns().len());
    }

    #[test]
    fn redacts_common_tokens() {
        let redactor = Redactor::new();
        let text = "key sk-abcdefghijklmnopqrstuvwx and ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        let out = redactor.redact(text);
        assert!(!out.contains("sk-abcdefghijklmnopqrstuvwx"));
        assert!(!out.contains("ghp_"));
        assert_eq!(out.matches(PLACEHOLDER).count(), 2);
    }

    #[test]
    fn redacts_private_key_block() {
        let redactor = Redactor::new();
        let text =
            "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nafter";
        let out = redactor.redact(text);
        assert!(out.starts_with("before\n"));
        assert!(out.ends_with("\nafter"));
        assert!(!out.contains("MIIabc"));
    }

    #[test]
    fn redacts_password_assignment_and_url() {
        let redactor = Redactor::new();
        assert_eq!(
            redactor.redact("password=hunter2hunter2").as_ref(),
            PLACEHOLDER
        );
        assert!(
            !redactor
                .redact("postgres://user:pw@db.internal/app")
                .contains("pw@")
        );
    }

    #[test]
    fn keeps_normal_text_and_does_not_copy() {
        let redactor = Redactor::new();
        let text = "total 12\ndrwxr-xr-x 2 root root";
        let out = redactor.redact(text);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out.as_ref(), text);
    }

    #[test]
    fn leaks_no_part_of_a_bearer_header() {
        let redactor = Redactor::new();
        let out = redactor.redact("Authorization: Bearer abcdef123456");
        assert_eq!(out.as_ref(), PLACEHOLDER);
    }
}
