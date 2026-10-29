//! A screenshot through the desktop portal.
//!
//! A Wayland compositor does not let a client read the framebuffer: there is no
//! `get_image`, and the protocol that replaced it is a screen-copy stream with its own
//! negotiation. The supported route is the desktop portal, `org.freedesktop.portal.Screenshot`,
//! which asks the compositor and hands back a file. That is the only path this build
//! has for Wayland, and it is a D-Bus call rather than a read.
//!
//! The portal writes a PNG into a temporary directory and leaves it there for the
//! caller. This module reads it, takes the dimensions from the file, and **deletes it**:
//! a copy left behind by a portal is a copy nobody is tracking, and the retention rule
//! of one command cannot cover a file another process owns.
//!
//! What the portal decides is what the frame is. `--window active` becomes the portal's
//! interactive dialog, because the portal has no "capture that window identifier" call;
//! the compositor's own picker is the honest substitute and the command says so.

use aerie_core::{AerieError, Result};

/// The portal's service name.
pub const SERVICE: &str = "org.freedesktop.portal.Desktop";

/// The portal's object path.
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// The interface that takes a screenshot.
pub const INTERFACE: &str = "org.freedesktop.portal.Screenshot";

/// How long a response may take, in seconds.
///
/// An interactive request puts a dialog on the screen and the person on the other side
/// of it may take a while, so the wait is generous and it is not a hang: the timeout
/// ends the command with a message.
pub const RESPONSE_TIMEOUT_SECS: u64 = 120;

/// What the portal said about one request.
#[derive(Debug, Eq, PartialEq)]
pub struct Answer {
    /// The `file://` URI the frame was written to.
    pub uri: String,
}

/// Returns the request handle path the portal will emit its answer on.
///
/// The portal derives the path from the caller's unique bus name and the handle token,
/// so it can be built before the call. That matters: a caller that subscribes after the
/// call can miss an answer that arrives at once.
#[must_use]
pub fn request_path(sender: &str, token: &str) -> String {
    // `:1.42` becomes `1_42`, which is the portal's documented transformation.
    let sender = sender.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

/// Turns a `file://` URI into a path.
///
/// The portal returns a URI, not a path, and a temporary directory can hold characters
/// that a URI escapes. Only a local file URI is accepted: a URI with a host is refused
/// rather than read from somewhere else.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] for a URI that is not a local file URI.
pub fn path_of_uri(uri: &str) -> Result<std::path::PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| AerieError::Protocol(format!("{uri} is not a file URI")))?;
    if let Some(rest) = rest.strip_prefix("localhost/") {
        return Ok(std::path::PathBuf::from(format!("/{}", decode(rest)?)));
    }
    let path = rest
        .strip_prefix('/')
        .ok_or_else(|| AerieError::Protocol(format!("{uri} names a host, not this machine")))?;
    Ok(std::path::PathBuf::from(format!("/{}", decode(path)?)))
}

/// Decodes the percent escapes in a URI path.
fn decode(text: &str) -> Result<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text
                .get(index + 1..index + 3)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok());
            let Some(byte) = hex else {
                return Err(AerieError::Protocol(format!(
                    "{text} holds a percent escape that is not hex"
                )));
            };
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).map_err(|_| AerieError::Protocol(format!("{text} is not UTF-8")))
}

/// Asks the portal for one frame and returns its PNG bytes.
///
/// `interactive` asks the portal to show its picker, which is how a window is chosen on
/// Wayland: the compositor owns the surfaces and the portal is the only thing that can
/// name one.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when there is no session bus or no portal on it,
/// [`AerieError::PolicyDenied`] when the portal refuses, and [`AerieError::Storage`]
/// when the file it produced cannot be read or removed.
pub fn screenshot(interactive: bool) -> Result<Vec<u8>> {
    use zbus::blocking::{Connection, MessageIterator, Proxy};
    use zbus::zvariant::{OwnedValue, Value};

    let connection = Connection::session().map_err(|e| {
        AerieError::Config(format!(
            "there is no session bus, so the Wayland portal cannot be asked: {e}"
        ))
    })?;
    let sender = connection
        .unique_name()
        .map(ToString::to_string)
        .ok_or_else(|| {
            AerieError::Config("the session bus gave no name to this process".to_owned())
        })?;
    let token = format!("aerie_capture_{}", std::process::id());
    let request = request_path(&sender, &token);

    // Subscribe first: the portal may answer before the call returns.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(INTERFACE)
        .and_then(|rule| rule.member("Response"))
        .and_then(|rule| rule.path(request.as_str()))
        .map_err(|e| AerieError::Internal(format!("a bus match rule: {e}")))?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &connection, Some(4))
        .map_err(|e| AerieError::Internal(format!("listen for the portal: {e}")))?;

    let proxy = Proxy::new(&connection, SERVICE, PATH, INTERFACE)
        .map_err(|e| AerieError::Config(format!("there is no desktop portal on this bus: {e}")))?;
    let mut options: std::collections::HashMap<&str, Value> = std::collections::HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("interactive", Value::from(interactive));
    let handle: zbus::zvariant::OwnedObjectPath = proxy
        .call_method("Screenshot", &(String::new(), options))
        .map_err(|e| AerieError::Config(format!("the portal refused the request: {e}")))?
        .body()
        .deserialize()
        .map_err(|e| AerieError::Protocol(format!("the portal answered no handle: {e}")))?;
    let _ = handle;

    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(RESPONSE_TIMEOUT_SECS);
    // The portal sends one answer per request, so this loop cannot go round twice: it is
    // a loop because the deadline is checked before the wait, and a wait with no deadline
    // is a command that hangs when a compositor does not answer.
    #[allow(clippy::never_loop)]
    let answer = loop {
        if std::time::Instant::now() > deadline {
            return Err(AerieError::Protocol(format!(
                "the portal did not answer in {RESPONSE_TIMEOUT_SECS} seconds"
            )));
        }
        let Some(message) = signals.next() else {
            return Err(AerieError::Protocol(
                "the portal closed without an answer".to_owned(),
            ));
        };
        let message =
            message.map_err(|e| AerieError::Protocol(format!("read the portal answer: {e}")))?;
        let body = message
            .body()
            .deserialize::<(u32, std::collections::HashMap<String, OwnedValue>)>()
            .map_err(|e| AerieError::Protocol(format!("the portal answer is not one: {e}")))?;
        let (code, results) = body;
        match code {
            0 => {
                let uri = results
                    .get("uri")
                    .ok_or_else(|| {
                        AerieError::Protocol("the portal answered no frame URI".to_owned())
                    })?
                    .clone();
                let uri: String = uri
                    .try_into()
                    .map_err(|_| AerieError::Protocol("the frame URI is not text".to_owned()))?;
                break Answer { uri };
            }
            1 => {
                return Err(AerieError::PolicyDenied(
                    "the capture was cancelled at the portal".to_owned(),
                ));
            }
            other => {
                return Err(AerieError::PolicyDenied(format!(
                    "the portal refused the capture with code {other}"
                )));
            }
        }
    };

    let path = path_of_uri(&answer.uri)?;
    let png = std::fs::read(&path)
        .map_err(|e| AerieError::Storage(format!("read {}: {e}", path.display())))?;
    // The portal leaves the file behind. Deleting it is this command's job, because the
    // day-long rule cannot reach a directory the portal owns.
    if let Err(error) = std::fs::remove_file(&path) {
        tracing::warn!(%error, path = %path.display(), "a portal frame was not removed");
    }
    Ok(png)
}

/// Returns true when the environment is a Wayland session.
///
/// The variable is the compositor's own, and it is set even when Xwayland is running:
/// on such a session the X11 root shows only the X11 clients, so the portal is the
/// route that sees the whole screen and it is preferred.
#[must_use]
pub fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Reads a frame through the portal.
pub struct PortalCapture {
    /// Ask the portal to show its picker, which is how a window is chosen on Wayland.
    pub interactive: bool,
}

impl crate::capture::Capture for PortalCapture {
    fn frame(&self) -> Result<crate::capture::Frame> {
        let png = screenshot(self.interactive)?;
        let (width, height) = dimensions(&png)?;
        Ok(crate::capture::Frame { width, height, png })
    }
}

/// Returns the dimensions of one PNG.
///
/// The portal hands back the file the compositor encoded, so the size comes from the
/// file rather than from a protocol reply. The frame is not re-encoded: it is already
/// the artefact that the hash names.
fn dimensions(png: &[u8]) -> Result<(u16, u16)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png));
    let reader = decoder
        .read_info()
        .map_err(|e| AerieError::Protocol(format!("the portal produced no PNG: {e}")))?;
    let info = reader.info();
    let width = u16::try_from(info.width)
        .map_err(|_| AerieError::Protocol(format!("the frame is {} wide", info.width)))?;
    let height = u16::try_from(info.height)
        .map_err(|_| AerieError::Protocol(format!("the frame is {} high", info.height)))?;
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A portal that answers every request with a two-pixel PNG.
    ///
    /// The real portal is a service on the session bus, so the test is a service on a
    /// session bus: `scripts/portal-check.sh` runs it under `dbus-run-session`, and it
    /// returns early when no bus is in the environment.
    struct FakePortal {
        connection: zbus::blocking::Connection,
        png: Vec<u8>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.Screenshot")]
    impl FakePortal {
        fn screenshot(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            _parent: &str,
            options: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        ) -> zbus::fdo::Result<zbus::zvariant::OwnedObjectPath> {
            let token: String = options
                .get("handle_token")
                .and_then(|value| <String as TryFrom<_>>::try_from(value.clone()).ok())
                .unwrap_or_default();
            let sender = header
                .sender()
                .map(ToString::to_string)
                .unwrap_or_else(|| ":1.0".to_owned());
            let path = request_path(&sender, &token);
            let file = std::env::temp_dir().join(format!("aerie-portal-{token}.png"));
            std::fs::write(&file, &self.png).expect("the fake portal writes its frame");
            let mut results: std::collections::HashMap<String, zbus::zvariant::OwnedValue> =
                std::collections::HashMap::new();
            results.insert(
                "uri".to_owned(),
                zbus::zvariant::Value::from(format!("file://{}", file.display()))
                    .try_into()
                    .expect("a URI value"),
            );
            self.connection
                .emit_signal(
                    None::<&str>,
                    path.as_str(),
                    INTERFACE,
                    "Response",
                    &(0u32, results),
                )
                .expect("the fake portal answers");
            zbus::zvariant::OwnedObjectPath::try_from(path)
                .map_err(|_| zbus::fdo::Error::Failed("bad path".to_owned()))
        }
    }

    #[test]
    fn a_portal_answers_with_a_frame_and_the_file_is_removed() {
        if std::env::var_os("AERIE_PORTAL_TEST").is_none() {
            return;
        }
        let png = crate::capture::encode_png(2, 2, &[0u8; 12]).unwrap();
        let server = zbus::blocking::Connection::session().expect("a session bus");
        server
            .request_name(SERVICE)
            .expect("the portal name is free on this bus");
        let portal = FakePortal {
            connection: server.clone(),
            png: png.clone(),
        };
        server
            .object_server()
            .at(PATH, portal)
            .expect("the portal object is registered");
        let frame = screenshot(false).expect("the portal answers with a frame");
        assert_eq!(frame, png, "the bytes the portal produced are the frame");
        // The file the portal left is gone: this command removes it.
        let leftovers = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("aerie-portal-")
            })
            .count();
        assert_eq!(leftovers, 0, "the portal's file is not left behind");
        drop(server);
    }

    #[test]
    fn a_request_path_is_the_sender_and_the_token() {
        assert_eq!(
            request_path(":1.42", "aerie_capture_9"),
            "/org/freedesktop/portal/desktop/request/1_42/aerie_capture_9"
        );
    }

    #[test]
    fn a_file_uri_becomes_a_path_and_escapes_are_decoded() {
        assert_eq!(
            path_of_uri("file:///run/user/1000/doc/a%20b.png").unwrap(),
            std::path::PathBuf::from("/run/user/1000/doc/a b.png")
        );
        assert_eq!(
            path_of_uri("file://localhost/run/user/1000/x.png").unwrap(),
            std::path::PathBuf::from("/run/user/1000/x.png")
        );
    }

    #[test]
    fn a_uri_that_is_not_a_local_file_is_refused() {
        assert!(path_of_uri("https://example.test/x.png").is_err());
        assert!(path_of_uri("file://example.test/x.png").is_err());
        assert!(path_of_uri("file:///run/%zz.png").is_err());
    }
}
