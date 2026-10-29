//! The clipboard, over the X11 selection protocol.
//!
//! A clipboard is not a buffer the server owns: an application owns a *selection*, and
//! a reader asks the owner for it. That has two consequences this module is built
//! around. A read is a request to another process, which may refuse or be slow, so it
//! has a deadline. And a write is not a store: the writer must stay alive and answer
//! requests, so `set` runs until its lifetime ends and then gives the selection back.
//!
//! Only `UTF8_STRING` is offered and only text is asked for. A clipboard that holds an
//! image or a rich document is not read here, because the tool that asked gets text and
//! a silent conversion would be a lie about what was on the clipboard.
//!
//! Clipboard content is untrusted. [`looks_sensitive`] is a conservative shape check —
//! a private key, a token with a known prefix, a long random-looking string — and the
//! command refuses to print a match until the operator says so, because the one thing a
//! clipboard is reliably used for is moving a secret from one window to another.

use std::time::Duration;

/// The most a read will take.
pub const MAX_BYTES: usize = 1024 * 1024;

/// How long a read waits for the owner to answer.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a write owns the selection when no lifetime is given.
pub const DEFAULT_OWN_SECS: u64 = 30;

/// One clipboard read.
#[derive(Debug, Eq, PartialEq)]
pub struct Read {
    /// The text the owner returned.
    pub text: String,
    /// True when the text looks like a secret.
    pub sensitive: Option<String>,
}

/// Returns why a text looks like a secret, or `None`.
///
/// The check is a shape, not a scan of a database: it finds the prefixes and headers that
/// providers use, a private-key block, and a long string with no spaces that is mostly
/// random-looking characters. It cannot prove a text is not a secret, and it says so in
/// the documentation rather than implying a guarantee.
#[must_use]
pub fn looks_sensitive(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.len() < 8 {
        return None;
    }
    const HEADERS: [&str; 6] = ["-----BEGIN", "ghp_", "gho_", "github_pat_", "sk-", "xoxb-"];
    for header in HEADERS {
        if trimmed.contains(header) {
            return Some(format!("a text that holds `{header}`"));
        }
    }
    for prefix in ["AKIA", "ASIA"] {
        if trimmed.starts_with(prefix) && trimmed.len() >= 20 {
            return Some(format!("a text that starts with `{prefix}`"));
        }
    }
    // A single token with no spaces, long, and mixed enough to be random. A path, a URL,
    // or a sentence has punctuation that this rules out.
    if !trimmed.contains(char::is_whitespace) && trimmed.len() >= 32 {
        let letters = trimmed.chars().filter(char::is_ascii_alphabetic).count();
        let digits = trimmed.chars().filter(char::is_ascii_digit).count();
        let signs = trimmed
            .chars()
            .filter(|c| matches!(c, '-' | '_' | '+' | '/' | '='))
            .count();
        if digits >= 4 && signs >= 1 && letters >= 8 {
            return Some("a long single token with digits and separator characters".to_owned());
        }
        if trimmed.chars().all(|c| c.is_ascii_hexdigit()) && trimmed.len() >= 32 {
            return Some("a long hexadecimal value".to_owned());
        }
        // A base64 secret can hold no digits and no separators, so the case mix is what
        // separates it from a word: forty characters of base64 alphabet with both cases
        // is not prose.
        if trimmed.len() >= 40
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
            && trimmed.chars().any(|c| c.is_ascii_uppercase())
            && trimmed.chars().any(|c| c.is_ascii_lowercase())
        {
            return Some("a long base64-shaped value".to_owned());
        }
    }
    None
}

#[cfg(unix)]
mod x11 {
    use super::{MAX_BYTES, READ_TIMEOUT, Read, looks_sensitive};
    use aerie_core::{AerieError, Result};
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
    };

    /// The atoms one clipboard exchange needs.
    struct Atoms {
        clipboard: u32,
        utf8: u32,
        targets: u32,
        property: u32,
        text: u32,
    }

    fn atoms(connection: &impl Connection) -> Result<Atoms> {
        let intern = |name: &[u8]| -> Result<u32> {
            Ok(connection
                .intern_atom(false, name)
                .map_err(|e| AerieError::Internal(format!("intern atom: {e}")))?
                .reply()
                .map_err(|e| AerieError::Internal(format!("intern atom: {e}")))?
                .atom)
        };
        Ok(Atoms {
            clipboard: intern(b"CLIPBOARD")?,
            utf8: intern(b"UTF8_STRING")?,
            targets: intern(b"TARGETS")?,
            property: intern(b"AERIE_CLIPBOARD")?,
            text: intern(b"TEXT")?,
        })
    }

    /// A hidden window to ask from or serve on.
    fn window(connection: &impl Connection, root: u32) -> Result<u32> {
        let window = connection
            .generate_id()
            .map_err(|e| AerieError::Internal(format!("window id: {e}")))?;
        connection
            .create_window(
                x11rb::COPY_FROM_PARENT as u8,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(|e| AerieError::Internal(format!("create the window: {e}")))?;
        Ok(window)
    }

    /// Reads the clipboard.
    pub fn read() -> Result<Read> {
        if std::env::var_os("DISPLAY").is_none() {
            return Err(AerieError::Config(
                "there is no X11 display, so there is no clipboard to read".to_owned(),
            ));
        }
        let (connection, screen_number) = x11rb::connect(None)
            .map_err(|e| AerieError::Config(format!("connect to the display: {e}")))?;
        let root = connection.setup().roots[screen_number].root;
        let atoms = atoms(&connection)?;
        let window = window(&connection, root)?;
        let owner = connection
            .get_selection_owner(atoms.clipboard)
            .map_err(|e| AerieError::Internal(format!("ask the owner: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("ask the owner: {e}")))?
            .owner;
        if owner == x11rb::NONE {
            return Err(AerieError::NotFound(
                "the clipboard is empty: no window owns it".to_owned(),
            ));
        }
        connection
            .convert_selection(window, atoms.clipboard, atoms.utf8, atoms.property, 0u32)
            .map_err(|e| AerieError::Internal(format!("ask for the text: {e}")))?;
        connection
            .flush()
            .map_err(|e| AerieError::Internal(format!("flush: {e}")))?;
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AerieError::Protocol(
                    "the clipboard owner did not answer".to_owned(),
                ));
            }
            let event = poll_event(&connection, remaining)?;
            let Some(event) = event else {
                continue;
            };
            if let x11rb::protocol::Event::SelectionNotify(notify) = event {
                if notify.property == x11rb::NONE {
                    return Err(AerieError::NotFound(
                        "the clipboard owner refused the text".to_owned(),
                    ));
                }
                let reply = connection
                    .get_property(
                        true,
                        window,
                        notify.property,
                        AtomEnum::ANY,
                        0,
                        4 * 1024 * 1024,
                    )
                    .map_err(|e| AerieError::Internal(format!("read the text: {e}")))?
                    .reply()
                    .map_err(|e| AerieError::Internal(format!("read the text: {e}")))?;
                if reply.value.len() > MAX_BYTES {
                    return Err(AerieError::Invalid(format!(
                        "the clipboard holds {} bytes and a read takes {MAX_BYTES}",
                        reply.value.len()
                    )));
                }
                let text = String::from_utf8(reply.value).map_err(|_| {
                    AerieError::Protocol("the clipboard does not hold UTF-8 text".to_owned())
                })?;
                let sensitive = looks_sensitive(&text);
                return Ok(Read { text, sensitive });
            }
        }
    }

    /// Waits up to `wait` for one event, returning `None` when there was none.
    fn poll_event(
        connection: &impl Connection,
        wait: Duration,
    ) -> Result<Option<x11rb::protocol::Event>> {
        // `poll_for_event` is non-blocking, so the wait is a sleep between polls. The
        // alternative is a blocking read with no timeout, and a clipboard owner that
        // never answers would then hang the command.
        for _ in 0..wait.as_millis().max(1) {
            match connection.poll_for_event() {
                Ok(Some(event)) => return Ok(Some(event)),
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(error) => {
                    return Err(AerieError::Internal(format!("read an event: {error}")));
                }
            }
        }
        Ok(None)
    }

    /// Owns the clipboard and answers requests until `seconds` have passed.
    pub fn set(text: &str, seconds: u64) -> Result<()> {
        if std::env::var_os("DISPLAY").is_none() {
            return Err(AerieError::Config(
                "there is no X11 display, so there is no clipboard to write".to_owned(),
            ));
        }
        let (connection, screen_number) = x11rb::connect(None)
            .map_err(|e| AerieError::Config(format!("connect to the display: {e}")))?;
        let root = connection.setup().roots[screen_number].root;
        let atoms = atoms(&connection)?;
        let window = window(&connection, root)?;
        connection
            .set_selection_owner(window, atoms.clipboard, 0u32)
            .map_err(|e| AerieError::Internal(format!("claim the clipboard: {e}")))?;
        connection
            .flush()
            .map_err(|e| AerieError::Internal(format!("flush: {e}")))?;
        let owner = connection
            .get_selection_owner(atoms.clipboard)
            .map_err(|e| AerieError::Internal(format!("check the owner: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("check the owner: {e}")))?
            .owner;
        if owner != window {
            return Err(AerieError::PolicyDenied(
                "another window holds the clipboard".to_owned(),
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(seconds.max(1));
        while Instant::now() < deadline {
            let Some(event) = poll_event(&connection, Duration::from_millis(50))? else {
                continue;
            };
            match event {
                x11rb::protocol::Event::SelectionRequest(request) => {
                    // Only the text targets are offered. A request for anything else is
                    // refused, which a client sees as an empty answer and not as a hang.
                    let target = if request.target == atoms.targets
                        || request.target == atoms.utf8
                        || request.target == atoms.text
                        || request.target == u32::from(AtomEnum::STRING)
                    {
                        atoms.utf8
                    } else {
                        x11rb::NONE
                    };
                    let property = if request.property == x11rb::NONE {
                        request.target
                    } else {
                        request.property
                    };
                    if target != x11rb::NONE {
                        connection
                            .change_property(
                                PropMode::REPLACE,
                                request.requestor,
                                property,
                                atoms.utf8,
                                8,
                                u32::try_from(text.len()).unwrap_or(u32::MAX),
                                text.as_bytes(),
                            )
                            .map_err(|e| {
                                AerieError::Internal(format!("answer the request: {e}"))
                            })?;
                    }
                    connection
                        .send_event(
                            false,
                            request.requestor,
                            EventMask::NO_EVENT,
                            x11rb::protocol::xproto::SelectionNotifyEvent {
                                response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                                sequence: 0,
                                time: request.time,
                                requestor: request.requestor,
                                selection: request.selection,
                                target: request.target,
                                property: if target == x11rb::NONE {
                                    x11rb::NONE
                                } else {
                                    property
                                },
                            },
                        )
                        .map_err(|e| AerieError::Internal(format!("answer the request: {e}")))?;
                    connection
                        .flush()
                        .map_err(|e| AerieError::Internal(format!("flush: {e}")))?;
                }
                x11rb::protocol::Event::SelectionClear(_) => {
                    // Another window took the selection, which is the normal end of a
                    // write. Nothing to do; the loop ends with the connection.
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
pub use x11::{read, set};

/// A backend for a platform with no clipboard in this build.
#[cfg(not(unix))]
pub fn read() -> aerie_core::Result<Read> {
    Err(aerie_core::AerieError::Config(
        "the clipboard is not built for this platform".to_owned(),
    ))
}

/// A backend for a platform with no clipboard in this build.
#[cfg(not(unix))]
pub fn set(_text: &str, _seconds: u64) -> aerie_core::Result<()> {
    Err(aerie_core::AerieError::Config(
        "the clipboard is not built for this platform".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_key_and_a_token_are_recognised() {
        assert!(looks_sensitive("-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n").is_some());
        assert!(looks_sensitive("sk-live-abcdefghijklmnop").is_some());
        assert!(looks_sensitive("ghp_0123456789abcdefghij").is_some());
        assert!(looks_sensitive("AKIAIOSFODNN7EXAMPLE").is_some());
        assert!(looks_sensitive("c0ffee1234567890abcdef0123456789").is_some());
        assert!(looks_sensitive("Zm9vYmFyYmF6cXV1eGNvcmdlZ3JhdWx0Z2FycGx5").is_some());
    }

    #[test]
    fn ordinary_text_and_a_path_are_not() {
        assert_eq!(looks_sensitive("the build passed"), None);
        assert_eq!(looks_sensitive("/home/owner/code/aerie"), None);
        assert_eq!(looks_sensitive("https://example.test/a/b?c=d"), None);
        assert_eq!(looks_sensitive(""), None);
        assert_eq!(looks_sensitive("short"), None);
        // A checksum with its algorithm is a digest and not a secret, so it is not
        // matched: flagging every pasted hash would teach an operator to pass
        // `--allow-sensitive` as a habit.
        assert_eq!(
            looks_sensitive(
                "sha256:9f2c8a1b4d6e8f0a2c4b6d8e0f1a3c5b7d9e1f3a5c7b9d1e3f5a7c9b1d3e5f7a"
            ),
            None
        );
        // A long sentence with spaces is not a token, whatever its length.
        assert_eq!(
            looks_sensitive("a sentence that is long enough to be more than thirty two characters"),
            None
        );
    }

    /// Round trip through a real X server.
    ///
    /// Gated like the capture tests: it needs a display, and `scripts/clipboard-check.sh`
    /// provides one under Xvfb.
    #[cfg(unix)]
    #[test]
    fn a_write_can_be_read_back_by_another_client() {
        if std::env::var_os("AERIE_X11_TEST").is_none() || std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let writer = std::thread::spawn(|| set("aerie clipboard round trip", 5));
        // Give the writer the selection before the read asks for it.
        for _ in 0..100 {
            if let Ok(read) = read()
                && read.text == "aerie clipboard round trip"
            {
                assert_eq!(read.sensitive, None);
                writer.join().unwrap().unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        writer.join().unwrap().unwrap();
        panic!("the text that was written was not read back");
    }
}
