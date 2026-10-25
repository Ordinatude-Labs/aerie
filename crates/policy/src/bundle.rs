//! A versioned policy bundle.
//!
//! A bundle is data, not code. It holds the mode, the ordered rules, the
//! allowed roots, and extra protected paths. The bundle has a version and a
//! content hash, and every run records the version it used.

use aerie_core::{AerieError, Result};
use globset::{Glob, GlobMatcher};
use serde::{Deserialize, Serialize};

use crate::decision::Decision;
use crate::mode::PolicyMode;

/// What a rule does when it matches.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    /// Run without an approval.
    Allow,
    /// Ask the user.
    Ask,
    /// Refuse.
    Deny,
}

/// One ordered rule.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    /// A stable identifier, shown in the UI and the audit log.
    pub id: String,
    /// The tie-breaker. A higher number wins.
    pub priority: i32,
    /// The effect when the rule matches.
    pub effect: RuleEffect,
    /// The binary name. `*` matches any binary.
    pub binary: String,
    /// Globs that match the joined arguments. An empty list matches any
    /// arguments.
    #[serde(default)]
    pub arg_globs: Vec<String>,
}

/// A policy bundle.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyBundle {
    /// The bundle identifier.
    pub bundle: String,
    /// The bundle version. A change to any field needs a new version.
    pub version: String,
    /// The mode for R0 and R1 work.
    pub mode: PolicyMode,
    /// The roots where writes are allowed.
    #[serde(default)]
    pub path_roots: Vec<String>,
    /// Extra protected paths for this installation.
    #[serde(default)]
    pub protected_paths: Vec<String>,
    /// The ordered rules.
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

impl PolicyBundle {
    /// Parses a bundle from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] on invalid JSON, an unknown field, a
    /// duplicate rule identifier, or an invalid glob.
    pub fn from_json(text: &str) -> Result<Self> {
        let bundle: Self = serde_json::from_str(text)
            .map_err(|e| AerieError::Invalid(format!("policy bundle: {e}")))?;
        bundle.validate()?;
        Ok(bundle)
    }

    /// Checks that the bundle is usable.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a duplicate rule identifier or an
    /// invalid glob.
    pub fn validate(&self) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for rule in &self.rules {
            if !seen.insert(&rule.id) {
                return Err(AerieError::Invalid(format!(
                    "duplicate rule id: {}",
                    rule.id
                )));
            }
            for glob in &rule.arg_globs {
                Glob::new(glob)
                    .map_err(|e| AerieError::Invalid(format!("rule {}: {e}", rule.id)))?;
            }
        }
        Ok(())
    }

    /// Returns the SHA-256 of the canonical bundle, in hex.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Internal`] when the bundle cannot be written as
    /// JSON.
    pub fn sha256_hex(&self) -> Result<String> {
        let value = serde_json::to_value(self)
            .map_err(|e| AerieError::Internal(format!("policy bundle: {e}")))?;
        aerie_core::canonical::canonical_sha256_hex(&value)
    }

    /// Returns the highest-priority rule that matches an argument vector.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when a rule holds an invalid glob.
    pub fn matching_rule(&self, argv: &[String]) -> Result<Option<&PolicyRule>> {
        if argv.is_empty() {
            return Ok(None);
        }
        let binary = std::path::Path::new(&argv[0])
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&argv[0]);
        let joined = argv[1..].join(" ");
        let mut best: Option<(&PolicyRule, i32)> = None;
        for rule in &self.rules {
            if rule.binary != "*" && rule.binary != binary {
                continue;
            }
            if !rule.arg_globs.is_empty() && !matches_any(&rule.arg_globs, &joined)? {
                continue;
            }
            let better = match best {
                Some((current, priority)) => {
                    rule.priority > priority || (rule.priority == priority && rule.id < current.id)
                }
                None => true,
            };
            if better {
                best = Some((rule, rule.priority));
            }
        }
        Ok(best.map(|(rule, _)| rule))
    }

    /// Turns a rule into a decision.
    #[must_use]
    pub fn rule_decision(rule: &PolicyRule) -> Decision {
        match rule.effect {
            RuleEffect::Allow => Decision::allow(format!("rule {}", rule.id)),
            RuleEffect::Ask => Decision::ask(format!("rule {}", rule.id), false),
            RuleEffect::Deny => Decision::deny(format!("rule {}", rule.id), false),
        }
    }
}

fn matches_any(globs: &[String], text: &str) -> Result<bool> {
    for pattern in globs {
        let matcher: GlobMatcher = Glob::new(pattern)
            .map_err(|e| AerieError::Invalid(format!("glob {pattern}: {e}")))?
            .compile_matcher();
        if matcher.is_match(text) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUNDLE: &str = r#"{
      "bundle": "default",
      "version": "1.0.0",
      "mode": "ask_writes",
      "path_roots": ["/srv/app"],
      "rules": [
        {"id": "allow-git-read", "priority": 10, "effect": "allow", "binary": "git", "arg_globs": ["status*", "diff*"]},
        {"id": "deny-curl-pipe", "priority": 50, "effect": "deny", "binary": "curl", "arg_globs": []},
        {"id": "ask-curl", "priority": 1, "effect": "ask", "binary": "curl", "arg_globs": []}
      ]
    }"#;

    fn loaded() -> PolicyBundle {
        PolicyBundle::from_json(BUNDLE).unwrap()
    }

    #[test]
    fn parses_and_hashes() {
        let bundle = loaded();
        assert_eq!(bundle.mode, PolicyMode::AskWrites);
        assert_eq!(bundle.sha256_hex().unwrap().len(), 64);
    }

    #[test]
    fn version_change_changes_the_hash() {
        let a = loaded();
        let mut b = loaded();
        b.version = "1.0.1".to_owned();
        assert_ne!(a.sha256_hex().unwrap(), b.sha256_hex().unwrap());
    }

    #[test]
    fn highest_priority_rule_wins() {
        let bundle = loaded();
        let rule = bundle
            .matching_rule(&["curl".to_owned(), "http://x".to_owned()])
            .unwrap()
            .unwrap();
        assert_eq!(rule.id, "deny-curl-pipe");
        assert!(PolicyBundle::rule_decision(rule).is_denied());
    }

    #[test]
    fn glob_match_selects_the_rule() {
        let bundle = loaded();
        assert!(
            bundle
                .matching_rule(&["git".to_owned(), "status".to_owned()])
                .unwrap()
                .is_some()
        );
        assert!(
            bundle
                .matching_rule(&["git".to_owned(), "push".to_owned()])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unknown_field_is_refused() {
        let text = BUNDLE.replace("\"mode\"", "\"surprise\": 1, \"mode\"");
        assert!(PolicyBundle::from_json(&text).is_err());
    }

    #[test]
    fn duplicate_rule_id_is_refused() {
        let text = BUNDLE.replace("ask-curl", "allow-git-read");
        assert!(PolicyBundle::from_json(&text).is_err());
    }

    #[test]
    fn invalid_glob_is_refused() {
        let text = BUNDLE.replace("status*", "[");
        assert!(PolicyBundle::from_json(&text).is_err());
    }

    #[test]
    fn empty_argv_matches_nothing() {
        assert!(loaded().matching_rule(&[]).unwrap().is_none());
    }
}
