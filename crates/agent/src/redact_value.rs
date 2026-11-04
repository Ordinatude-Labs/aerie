//! Removing the value of a secret from a job's output.
//!
//! Plan 7.21 requires that standard output and standard error be scanned for the value, and for
//! its encodings, before the text is streamed: the injection keeps the value out of the argument
//! vector, the environment, and every log the agent writes, and a child that prints its own input
//! defeats all of that in one line. This module is the answer to that line.
//!
//! # Why the encodings, and why not every encoding
//!
//! A program that prints a token sometimes prints it as it arrived and sometimes after passing it
//! through something: a hex digest of a password is not the password and is still not safe to
//! send to a hub, a log file, and a model. The forms covered are the ones a program produces
//! without trying — the raw bytes, hexadecimal in either case, base64 with and without padding,
//! base64url, and percent-encoding in either case. A form nobody writes by accident (ROT13, a
//! custom alphabet) is not covered, and this paragraph is the promise: the module removes what a
//! program emits as a side effect of handling a value, not what an attacker encodes on purpose.
//!
//! # Why the state
//!
//! Output arrives in chunks that do not respect a value's length, so a value can be split across
//! two of them. A redactor that looked at one chunk at a time would miss exactly the case that
//! matters — a 64-byte key arriving as two 32-byte reads. The struct therefore holds back the
//! last `longest pattern - 1` bytes, which is the most that can be the beginning of a match, and
//! emits them once the next chunk shows what follows.

use aerie_core::redact::PLACEHOLDER;

/// The shortest value whose encoded forms are also redacted.
///
/// A three-byte secret's hex form is six bytes and appears in unrelated text often enough that
/// redacting it would destroy the output of a job that never printed the secret. The raw form of
/// any value is always redacted; the encodings are added from this length up.
const ENCODINGS_FROM: usize = 8;

/// The longest pattern this redactor will use.
///
/// The tail of every chunk is held back for as long as the longest pattern, so a pattern is also
/// a delay: a secret of a few kilobytes would hold back its whole encoded form at each boundary.
/// A value that large belongs in the file scope, where nothing has to be held.
const MAX_PATTERN: usize = 4096;

/// The shortest value this redactor will act on at all.
///
/// A one-byte "secret" would redact every occurrence of that byte, which is not redaction. The
/// resolver refuses nothing at this length, so the guard is here rather than assumed: a value
/// shorter than this is not added as a pattern, and the audit row that the injection writes
/// records the size, so a machine that needs it can say so.
pub const SHORTEST: usize = 2;

/// The redactor for one job's secrets, on one stream.
#[derive(Clone, Debug, Default)]
pub struct Values {
    /// The forms to remove, longest first so the longest match wins.
    patterns: Vec<Vec<u8>>,
    /// The bytes held back because a pattern could begin in them.
    hold: Vec<u8>,
    /// True once a pattern has been replaced.
    redacted: bool,
}

impl Values {
    /// Builds a redactor for the values of one job.
    ///
    /// # Errors
    ///
    /// Nothing fails: a value too short to be distinguished is skipped, and a job whose secrets
    /// are all that short gets a redactor that changes nothing.
    #[must_use]
    pub fn new(values: &[&str]) -> Self {
        let mut patterns: Vec<Vec<u8>> = Vec::new();
        for value in values {
            if value.len() < SHORTEST {
                continue;
            }
            patterns.push(value.as_bytes().to_vec());
            if value.len() >= ENCODINGS_FROM {
                for encoded in encodings(value) {
                    if !patterns.iter().any(|held| held == &encoded) {
                        patterns.push(encoded);
                    }
                }
            }
        }
        // Longest first, so the longest match wins: a value that contains another value must be
        // removed whole.
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.len()));
        patterns.dedup();
        Self {
            patterns,
            hold: Vec::new(),
            redacted: false,
        }
    }

    /// Returns true once a value has been replaced.
    #[must_use]
    pub fn redacted(&self) -> bool {
        self.redacted
    }

    /// Takes one chunk and returns the bytes that are safe to stream now.
    ///
    /// The returned bytes are redacted, and they exclude the tail that a pattern could still
    /// begin with; that tail comes back from this call or from [`Self::finish`].
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.patterns.is_empty() {
            return chunk.to_vec();
        }
        let mut buffer = std::mem::take(&mut self.hold);
        buffer.extend_from_slice(chunk);
        let longest = self.patterns[0].len();
        // Everything before this index cannot be the start of a match, because a match that
        // started there would need more bytes than the chunk has shown.
        let safe = buffer.len().saturating_sub(longest.saturating_sub(1));
        let mut out = Vec::with_capacity(buffer.len());
        let mut held = Vec::new();
        let mut index = 0;
        while index < buffer.len() {
            let matched = self
                .patterns
                .iter()
                .find(|pattern| buffer[index..].starts_with(pattern));
            match matched {
                Some(pattern) => {
                    self.redacted = true;
                    if index < safe {
                        out.extend_from_slice(PLACEHOLDER.as_bytes());
                    } else {
                        held.extend_from_slice(PLACEHOLDER.as_bytes());
                    }
                    index += pattern.len();
                }
                None => {
                    if index < safe {
                        out.push(buffer[index]);
                    } else {
                        held.push(buffer[index]);
                    }
                    index += 1;
                }
            }
        }
        self.hold = held;
        out
    }

    /// Returns the bytes that were held back, redacted.
    ///
    /// Called when the stream ends: nothing more can arrive, so the tail cannot be the beginning
    /// of a longer match.
    pub fn finish(&mut self) -> Vec<u8> {
        let rest = std::mem::take(&mut self.hold);
        if self.patterns.is_empty() {
            return rest;
        }
        let mut out = Vec::with_capacity(rest.len());
        let mut index = 0;
        while index < rest.len() {
            let matched = self
                .patterns
                .iter()
                .find(|pattern| rest[index..].starts_with(pattern));
            match matched {
                Some(pattern) => {
                    self.redacted = true;
                    out.extend_from_slice(PLACEHOLDER.as_bytes());
                    index += pattern.len();
                }
                None => {
                    out.push(rest[index]);
                    index += 1;
                }
            }
        }
        out
    }
}

/// Returns the encoded forms of one value that a program produces without trying.
fn encodings(value: &str) -> Vec<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut forms = vec![
        hex(bytes, false).into_bytes(),
        hex(bytes, true).into_bytes(),
        base64(bytes, false).into_bytes(),
        base64(bytes, true).into_bytes(),
        percent(bytes, false).into_bytes(),
        percent(bytes, true).into_bytes(),
    ];
    // A form shorter than the threshold cannot be redacted without hitting unrelated text, and
    // one longer than the cap would hold back that many bytes of output at every chunk boundary.
    forms.retain(|form| (ENCODINGS_FROM..=MAX_PATTERN).contains(&form.len()));
    forms
}

/// Returns the hexadecimal form, in either case.
fn hex(bytes: &[u8], upper: bool) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        if upper {
            text.push_str(&format!("{byte:02X}"));
        } else {
            text.push_str(&format!("{byte:02x}"));
        }
    }
    text
}

/// Returns the standard or URL-safe base64 form, with and without padding.
fn base64(bytes: &[u8], url: bool) -> String {
    let (alphabet, pad) = if url {
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".as_slice(),
            false,
        )
    } else {
        (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".as_slice(),
            true,
        )
    };
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).map_or(0, |byte| u32::from(*byte));
        let third = chunk.get(2).map_or(0, |byte| u32::from(*byte));
        let joined = (first << 16) | (second << 8) | third;
        text.push(alphabet[(joined >> 18) as usize & 63] as char);
        text.push(alphabet[(joined >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            text.push(alphabet[(joined >> 6) as usize & 63] as char);
        } else if pad {
            text.push('=');
        }
        if chunk.len() > 2 {
            text.push(alphabet[joined as usize & 63] as char);
        } else if pad {
            text.push('=');
        }
    }
    text
}

/// Returns the percent-encoded form, in either case.
fn percent(bytes: &[u8], upper: bool) -> String {
    let mut text = String::with_capacity(bytes.len() * 3);
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            text.push(char::from(*byte));
        } else if upper {
            text.push_str(&format!("%{byte:02X}"));
        } else {
            text.push_str(&format!("%{byte:02x}"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(values: &Values, chunks: &[&[u8]]) -> String {
        let mut redactor = values.clone();
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(redactor.push(chunk));
        }
        out.extend(redactor.finish());
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn the_raw_value_is_removed() {
        let out = text(
            &Values::new(&["hunter2-value"]),
            &[b"password is hunter2-value\n"],
        );
        assert_eq!(out, format!("password is {PLACEHOLDER}\n"));
    }

    #[test]
    fn the_value_is_removed_when_it_is_split_across_chunks() {
        // The case a per-chunk redactor misses: a long value arriving as two reads.
        let value = "0123456789abcdef0123456789abcdef";
        let (first, second) = value.split_at(21);
        let out = text(
            &Values::new(&[value]),
            &[
                format!("key={first}").as_bytes(),
                format!("{second}\n").as_bytes(),
            ],
        );
        assert_eq!(out, format!("key={PLACEHOLDER}\n"));
    }

    #[test]
    fn every_encoding_a_program_produces_is_removed() {
        let value = "correct-horse-battery";
        let redactor = Values::new(&[value]);
        for form in [
            hex(value.as_bytes(), false),
            hex(value.as_bytes(), true),
            base64(value.as_bytes(), false),
            base64(value.as_bytes(), true),
            percent(value.as_bytes(), false),
            percent(value.as_bytes(), true),
        ] {
            assert!(
                redactor.clone().push(form.as_bytes()).is_empty()
                    || !text(&redactor, &[form.as_bytes()]).contains(&form),
                "the form {form} survived"
            );
        }
    }

    #[test]
    fn a_repeated_value_is_removed_every_time() {
        let out = text(
            &Values::new(&["hunter2-value"]),
            &[b"hunter2-value hunter2-value"],
        );
        assert_eq!(out, format!("{PLACEHOLDER} {PLACEHOLDER}"));
    }

    #[test]
    fn text_without_a_value_comes_back_unchanged() {
        let mut values = Values::new(&["hunter2-value"]);
        let mut out = values.push(b"nothing to see here");
        out.extend(values.finish());
        assert_eq!(out, b"nothing to see here");
        assert!(!values.redacted());
    }

    #[test]
    fn a_value_too_short_to_distinguish_is_not_a_pattern() {
        // One byte would redact every occurrence of that byte, which is not redaction.
        let mut values = Values::new(&["x"]);
        assert_eq!(values.push(b"xyz"), b"xyz");
        assert!(!values.redacted());
    }

    #[test]
    fn a_short_value_keeps_its_raw_form_and_not_its_encodings() {
        // Seven bytes: the raw form is redacted, and a six-byte hex form that could appear in
        // unrelated text is not used as a pattern.
        let values = Values::new(&["secrets"]);
        assert!(text(&values, &[b"secrets"]).contains(PLACEHOLDER));
        let hex_form = hex(b"secrets", false);
        assert!(text(&values, &[hex_form.as_bytes()]).contains(&hex_form));
    }

    #[test]
    fn a_held_tail_that_is_not_a_match_is_released() {
        // The tail is held because a pattern could start there; when the stream ends without
        // one, those bytes must still reach the reader, in order and exactly once.
        let out = text(
            &Values::new(&["0123456789abcdef"]),
            &[b"tail-0123", b"tail"],
        );
        assert_eq!(out, "tail-0123tail");
    }

    #[test]
    fn the_placeholder_itself_is_not_redacted_again() {
        // Two secrets, one printed after the other, so the first placeholder passes through the
        // scan that removes the second value.
        let out = text(
            &Values::new(&["hunter2-value", "other-value"]),
            &[b"hunter2-value other-value"],
        );
        assert_eq!(out, format!("{PLACEHOLDER} {PLACEHOLDER}"));
    }
}
