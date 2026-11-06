//! A bounded description of a persistence change that holds no content.
//!
//! [ADR 0018](../../../docs/decisions/0018-persistence-approval-by-hash.md) approves a
//! persistence change by the SHA-256 of the content that was live when a person approved it.
//! The person who approves also needs to know what kind of change it is, and a report that
//! carried the bytes would be an exposure decision nobody has taken. This module is the middle
//! ground: a summary of line counts and of the class of each changed line, with no line text.
//!
//! # What the classes mean
//!
//! Each added or removed line is classified by a bounded reading of one line:
//!
//! * `comment`: the first non-blank character starts a comment (`#` or `;`).
//! * `string`: the value after the first `=` starts with a quote, or the line ends inside a
//!   quoted region.
//! * `blank`: the line holds only whitespace.
//! * `code`: everything else.
//!
//! The reading is one line at a time and does not carry a quote across lines, so a multi-line
//! shell string is reported as `string` only on the line where the quote opens. The class is a
//! hint that helps an approver, not a parser, and the documents say so.
//!
//! # The cap
//!
//! Either side larger than [`MAX_SUMMARY_BYTES`], or not UTF-8, makes the summary
//! `truncated` and leaves the counts at zero. A partial count would be worse than none: it
//! would read as a complete answer.

use serde::{Deserialize, Serialize};

/// The largest side this module reads.
pub const MAX_SUMMARY_BYTES: usize = 64 * 1024;

/// The number of changed lines of each class.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Classes {
    /// Lines that are neither a comment, a blank line, nor inside a string.
    pub code: u32,
    /// Lines whose first non-blank character starts a comment.
    pub comment: u32,
    /// Lines whose change is inside a quoted region.
    pub string: u32,
    /// Lines that hold only whitespace.
    pub blank: u32,
}

impl Classes {
    /// Returns the number of lines in the classes.
    #[must_use]
    pub const fn total(&self) -> u32 {
        self.code
            .saturating_add(self.comment)
            .saturating_add(self.string)
            .saturating_add(self.blank)
    }

    fn add(&mut self, line: &str) {
        match classify(line) {
            Class::Code => self.code = self.code.saturating_add(1),
            Class::Comment => self.comment = self.comment.saturating_add(1),
            Class::String => self.string = self.string.saturating_add(1),
            Class::Blank => self.blank = self.blank.saturating_add(1),
        }
    }

    /// Returns the classes as one line, with the empty ones left out.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        for (name, count) in [
            ("code", self.code),
            ("comment", self.comment),
            ("string", self.string),
            ("blank", self.blank),
        ] {
            if count > 0 {
                parts.push(format!("{count} {name}"));
            }
        }
        if parts.is_empty() {
            return "none".to_owned();
        }
        parts.join(", ")
    }
}

/// One line's class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
    /// Neither a comment nor a blank line nor inside a string.
    Code,
    /// The first non-blank character starts a comment.
    Comment,
    /// The change is inside a quoted region.
    String,
    /// Whitespace only.
    Blank,
}

/// A bounded, redacted description of one change.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// Lines in the live content with no counterpart in the baseline.
    pub added_lines: u32,
    /// Lines in the baseline with no counterpart in the live content.
    pub removed_lines: u32,
    /// The classes of the added lines.
    pub added: Classes,
    /// The classes of the removed lines.
    pub removed: Classes,
    /// The size of the baseline content.
    pub baseline_bytes: u64,
    /// The size of the live content. Zero when the file is gone.
    pub live_bytes: u64,
    /// True when a side was too large or was not UTF-8, so the counts are zero.
    pub truncated: bool,
}

impl Summary {
    /// Returns a summary that holds no count, because a side could not be read.
    #[must_use]
    pub fn unreadable(baseline_bytes: u64, live_bytes: u64) -> Self {
        Self {
            baseline_bytes,
            live_bytes,
            truncated: true,
            ..Self::default()
        }
    }

    /// Returns the summary as one line for a person, and never a line of the content.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.truncated {
            return format!(
                "{} -> {} bytes, too large or not text to summarize",
                self.baseline_bytes, self.live_bytes
            );
        }
        format!(
            "+{} -{} lines (added: {}; removed: {}), {} -> {} bytes",
            self.added_lines,
            self.removed_lines,
            self.added.describe(),
            self.removed.describe(),
            self.baseline_bytes,
            self.live_bytes
        )
    }
}

/// Describes one change without its content.
///
/// The counts are multiset counts, not a positional diff: a line that changed from one value to
/// another is one added line and one removed line. Config files are small and an approval asks
/// how much changed and of what kind, so the simpler reading is the honest one.
#[must_use]
pub fn summarize(baseline: &[u8], live: Option<&[u8]>) -> Summary {
    let live = live.unwrap_or(&[]);
    let baseline_bytes = u64::try_from(baseline.len()).unwrap_or(u64::MAX);
    let live_bytes = u64::try_from(live.len()).unwrap_or(u64::MAX);
    if baseline.len() > MAX_SUMMARY_BYTES || live.len() > MAX_SUMMARY_BYTES {
        return Summary::unreadable(baseline_bytes, live_bytes);
    }
    let (Ok(before), Ok(after)) = (std::str::from_utf8(baseline), std::str::from_utf8(live)) else {
        return Summary::unreadable(baseline_bytes, live_bytes);
    };
    let mut added = Classes::default();
    let mut removed = Classes::default();
    for line in unmatched(before, after) {
        removed.add(line);
    }
    for line in unmatched(after, before) {
        added.add(line);
    }
    Summary {
        added_lines: added.total(),
        removed_lines: removed.total(),
        added,
        removed,
        baseline_bytes,
        live_bytes,
        truncated: false,
    }
}

/// Returns the lines of `left` whose count exceeds their count in `right`.
fn unmatched<'a>(left: &'a str, right: &str) -> Vec<&'a str> {
    use std::collections::HashMap;

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for line in right.lines() {
        *counts.entry(line).or_default() += 1;
    }
    left.lines()
        .filter(|line| match counts.get_mut(line) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .collect()
}

/// Returns the class of one line.
#[must_use]
pub fn classify(line: &str) -> Class {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return Class::Blank;
    }
    if trimmed.starts_with('#') || trimmed.starts_with(';') {
        return Class::Comment;
    }
    if quoted_value(trimmed) || open_quote(trimmed) {
        return Class::String;
    }
    Class::Code
}

/// Returns true when the value after the first `=` starts with a quote.
fn quoted_value(line: &str) -> bool {
    line.split_once('=').is_some_and(|(_, value)| {
        let value = value.trim_start();
        value.starts_with('"') || value.starts_with('\'')
    })
}

/// Returns true when the line ends inside a quoted region.
///
/// The scan is one line and honours a backslash before a quote. It does not carry a state from
/// the line before, which is why the module documents the class as a hint.
fn open_quote(line: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' | '\'' => match quote {
                None => quote = Some(character),
                Some(open) if open == character => quote = None,
                Some(_) => {}
            },
            _ => {}
        }
    }
    quote.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_added_key_is_one_line_of_code() {
        let summary = summarize(b"# keys\n", Some(b"# keys\nssh-ed25519 AAAA owner\n"));
        assert_eq!(summary.added_lines, 1);
        assert_eq!(summary.removed_lines, 0);
        assert_eq!(summary.added.code, 1);
        assert!(!summary.truncated);
    }

    #[test]
    fn a_comment_and_a_blank_line_are_their_own_classes_and_the_counts_add_up() {
        let summary = summarize(b"", Some(b"# a note\n\nKey=Value\n"));
        assert_eq!(summary.added.comment, 1);
        assert_eq!(summary.added.blank, 1);
        assert_eq!(summary.added.code, 1);
        assert_eq!(summary.added.total(), summary.added_lines);
    }

    #[test]
    fn a_replaced_line_is_one_added_and_one_removed() {
        let summary = summarize(b"Key=old\n", Some(b"Key=new\n"));
        assert_eq!(summary.added_lines, 1);
        assert_eq!(summary.removed_lines, 1);
        assert_eq!(summary.added.code, 1);
        assert_eq!(summary.removed.code, 1);
    }

    #[test]
    fn a_change_inside_a_quoted_region_is_a_string() {
        assert_eq!(classify("Key=\"a value\""), Class::String);
        assert_eq!(classify("Key=a value"), Class::Code);
        assert_eq!(classify("Key=\"escaped \\\" quote"), Class::String);
        assert_eq!(classify("Key=plain \"quoted\" here"), Class::Code);
    }

    #[test]
    fn an_unchanged_file_is_zero_and_a_removed_file_counts_the_baseline() {
        let summary = summarize(b"a\nb\n", Some(b"a\nb\n"));
        assert_eq!(summary.added_lines, 0);
        assert_eq!(summary.removed_lines, 0);

        let gone = summarize(b"a\nb\n", None);
        assert_eq!(gone.removed_lines, 2);
        assert_eq!(gone.live_bytes, 0);
    }

    #[test]
    fn a_side_over_the_cap_is_truncated_and_counts_nothing() {
        let big = vec![b'a'; MAX_SUMMARY_BYTES + 1];
        let summary = summarize(&big, Some(b"a\n"));
        assert!(summary.truncated);
        assert_eq!(summary.added_lines, 0);
        assert_eq!(summary.baseline_bytes, big.len() as u64);
    }

    #[test]
    fn a_side_that_is_not_text_is_truncated() {
        let summary = summarize(&[0xff, 0xfe], Some(b"a\n"));
        assert!(summary.truncated);
        assert_eq!(summary.added_lines, 0);
    }

    #[test]
    fn the_description_holds_counts_and_no_line_of_content() {
        let live = b"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample owner@host\n";
        let summary = summarize(b"", Some(live));
        let text = summary.describe();
        assert!(text.contains("+1"), "{text}");
        assert!(text.contains("1 code"), "{text}");
        assert!(!text.contains("ssh-ed25519"), "{text}");
    }
}
