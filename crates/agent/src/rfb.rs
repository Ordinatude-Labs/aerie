//! Which client messages a desktop session may relay.
//!
//! A view-only session refuses input, and the obvious way to write that is to
//! refuse every frame the client sends. That is wrong, and it was wrong in a way
//! that made the safe mode useless: RFB is not a one-way stream. Before the
//! server sends a single pixel, the client has to say which pixel format it
//! wants and, more importantly, ask for an update. A session that refuses
//! everything sits at `ServerInit` forever, and the mode that exists so that
//! watching is safe is a mode in which nothing can be watched.
//!
//! So the agent has to know what it is relaying. This module is that knowledge:
//! it reads the client byte stream, reports where each message ends, and says
//! whether the message changes the machine or only describes the response.
//!
//! A session does not begin with a message type, though. The client first speaks
//! a version, then chooses a security type, then says whether it wants a shared
//! desktop, and only then starts sending messages. Those three are the
//! handshake, they go one way — towards the machine — and they are relayed. The
//! version is what the server is waiting for after `ServerInit`'s greeting: a
//! client that does not answer it waits for ever, which is how this module was
//! first tested and first found wanting.
//!
//! After the handshake, three message types are control — `SetPixelFormat` (0),
//! `SetEncodings` (2), `FramebufferUpdateRequest` (3) — and three are input:
//! `KeyEvent` (4), `PointerEvent` (5), `ClientCutText` (6). A control message is
//! relayed on a view-only session and an input message is not.
//!
//! Everything else is refused, and a refusal is permanent for the session. A
//! type the classifier does not know leaves it unable to find the next message
//! boundary, and a stream whose boundaries are unknown cannot be filtered: a
//! client could send one unknown byte and then a `KeyEvent` that this module
//! would read as payload. Losing the mapping between messages and bytes is
//! therefore treated as a failure of the session, not as a frame to skip.

/// `SetPixelFormat`: the format the client wants pixels in.
const SET_PIXEL_FORMAT: u8 = 0;
/// `SetEncodings`: the encodings the client can decode.
const SET_ENCODINGS: u8 = 2;
/// `FramebufferUpdateRequest`: the client asking for a rectangle.
const FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
/// `KeyEvent`: a key pressed or released. The machine changes.
const KEY_EVENT: u8 = 4;
/// `PointerEvent`: a pointer moved or clicked. The machine changes.
const POINTER_EVENT: u8 = 5;
/// `ClientCutText`: a paste. The machine changes.
const CLIENT_CUT_TEXT: u8 = 6;

/// The most a single client message may be, in bytes.
///
/// `ClientCutText` carries a length that the client chooses, so without a cap a
/// client could make the agent buffer without bound. The cap is larger than any
/// paste the clipboard path accepts.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// What one client message does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Intent {
    /// The message describes the response and does not touch the machine.
    Control,
    /// The message changes the machine, and a view-only session refuses it.
    Input,
}

/// The result of feeding bytes to a [`Framer`].
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Relay {
    /// Control messages, whole and in the order they arrived.
    ///
    /// A caller writes these and nothing else.
    pub control: Vec<u8>,
    /// How many input messages were refused.
    pub refused: usize,
    /// The first message type the classifier could not place, if any.
    ///
    /// The framer is desynchronised from this point and refuses everything that
    /// follows.
    pub unknown: Option<u8>,
}

impl Relay {
    /// Returns true when every byte fed in was a control message.
    ///
    /// This is the question the tests ask; the caller writes whatever control
    /// bytes arrived and reports the rest, so it has no use for the summary.
    #[cfg(test)]
    const fn is_clean(&self) -> bool {
        self.refused == 0 && self.unknown.is_none()
    }
}

/// The stage of the conversation that has no message type yet.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Stage {
    /// The twelve-byte protocol version the client answers with.
    #[default]
    Version,
    /// The one-byte security type choice.
    Security,
    /// The one-byte shared-desktop flag.
    Init,
    /// Everything after the handshake, which is typed.
    Messages,
}

/// The length of the version line, including its newline.
const VERSION_LEN: usize = 12;

/// A client byte stream, cut into messages.
#[derive(Debug, Default)]
pub struct Framer {
    /// Bytes of the message that is not yet complete.
    pending: Vec<u8>,
    /// How far into the conversation the client has got.
    stage: Stage,
    /// True once a message boundary was lost.
    broken: bool,
}

impl Framer {
    /// Builds a framer with nothing buffered.
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
            stage: Stage::Version,
            broken: false,
        }
    }

    /// Returns true when the stream can no longer be filtered.
    pub const fn is_broken(&self) -> bool {
        self.broken
    }

    /// Feeds bytes in and returns the control messages that completed.
    ///
    /// A partial message is buffered and reported when its last byte arrives, so
    /// a client that writes a request in two socket writes is handled.
    pub fn push(&mut self, bytes: &[u8]) -> Relay {
        if self.broken {
            return Relay {
                unknown: Some(UNPLACEABLE),
                ..Relay::default()
            };
        }
        self.pending.extend_from_slice(bytes);
        let mut relay = Relay::default();
        loop {
            if self.stage != Stage::Messages {
                match self.handshake(&mut relay) {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(()) => {
                        relay.unknown = Some(UNPLACEABLE);
                        break;
                    }
                }
            }
            match message_len(&self.pending) {
                Ok(None) => break,
                Ok(Some(len)) => {
                    let message: Vec<u8> = self.pending.drain(..len).collect();
                    match intent(message[0]) {
                        Some(Intent::Control) => relay.control.extend_from_slice(&message),
                        Some(Intent::Input) => relay.refused += 1,
                        None => {
                            self.broken = true;
                            relay.unknown = Some(message[0]);
                            break;
                        }
                    }
                }
                Err(message_type) => {
                    self.broken = true;
                    relay.unknown = Some(message_type);
                    break;
                }
            }
        }
        relay
    }

    /// Relays the part of the stream that carries no message type.
    ///
    /// Returns `Ok(true)` when a handshake message was relayed and the stream can
    /// be read again, `Ok(false)` when more bytes are needed, and `Err(())` when
    /// the bytes cannot be a handshake and the stream is broken.
    fn handshake(&mut self, relay: &mut Relay) -> std::result::Result<bool, ()> {
        let (needed, valid): (usize, fn(&[u8]) -> bool) = match self.stage {
            Stage::Version => (VERSION_LEN, |bytes: &[u8]| {
                bytes.starts_with(b"RFB ") && bytes.ends_with(b"\n")
            }),
            Stage::Security => (1, |_bytes: &[u8]| true),
            Stage::Init => (1, |bytes: &[u8]| bytes[0] <= 1),
            Stage::Messages => return Ok(true),
        };
        if self.pending.len() < needed {
            return Ok(false);
        }
        if !valid(&self.pending[..needed]) {
            self.broken = true;
            return Err(());
        }
        let message: Vec<u8> = self.pending.drain(..needed).collect();
        relay.control.extend_from_slice(&message);
        self.stage = match self.stage {
            Stage::Version => Stage::Security,
            Stage::Security => Stage::Init,
            Stage::Init | Stage::Messages => Stage::Messages,
        };
        Ok(true)
    }
}

/// The type reported when the stream is already unusable.
///
/// It is not a real RFB message type; it exists so that a second call reports a
/// refusal rather than a false success.
const UNPLACEABLE: u8 = u8::MAX;

/// Returns the intent of one message type, or `None` when it is not placeable.
const fn intent(message_type: u8) -> Option<Intent> {
    match message_type {
        SET_PIXEL_FORMAT | SET_ENCODINGS | FRAMEBUFFER_UPDATE_REQUEST => Some(Intent::Control),
        KEY_EVENT | POINTER_EVENT | CLIENT_CUT_TEXT => Some(Intent::Input),
        _ => None,
    }
}

/// Returns the length of the message at the front of `buffer`.
///
/// # Errors
///
/// Returns the message type when the message cannot be placed: an unknown type, a
/// negative length, or a length above [`MAX_MESSAGE`].
fn message_len(buffer: &[u8]) -> Result<Option<usize>, u8> {
    let Some(&message_type) = buffer.first() else {
        return Ok(None);
    };
    let fixed = match message_type {
        // Type, padding, and a 16-byte pixel format.
        SET_PIXEL_FORMAT => 20,
        // Type, padding, and two bytes that count the encodings.
        SET_ENCODINGS => 4,
        // Type, an incremental flag, and a four-number rectangle.
        FRAMEBUFFER_UPDATE_REQUEST => 10,
        // Type, a button mask, and two coordinates.
        POINTER_EVENT => 6,
        // Type, padding, and a key code.
        KEY_EVENT => 8,
        // Type, three bytes of padding, and a length that the client chooses.
        CLIENT_CUT_TEXT => 8,
        other => return Err(other),
    };
    if buffer.len() < fixed {
        return Ok(None);
    }
    let length = match message_type {
        SET_ENCODINGS => {
            let count = usize::from(u16::from_be_bytes([buffer[2], buffer[3]]));
            fixed.checked_add(count.saturating_mul(4))
        }
        CLIENT_CUT_TEXT => {
            let text = i32::from_be_bytes([buffer[4], buffer[5], buffer[6], buffer[7]]);
            usize::try_from(text)
                .ok()
                .and_then(|len| fixed.checked_add(len))
        }
        _ => Some(fixed),
    };
    let Some(length) = length else {
        return Err(message_type);
    };
    if length > MAX_MESSAGE {
        return Err(message_type);
    }
    if buffer.len() < length {
        return Ok(None);
    }
    Ok(Some(length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three handshake writes a client makes before any typed message.
    fn preamble() -> Vec<u8> {
        b"RFB 003.008\n\x01\x01".to_vec()
    }

    /// A framer that has already read the handshake.
    fn after_handshake() -> Framer {
        let mut framer = Framer::new();
        let relay = framer.push(&preamble());
        assert_eq!(relay.control, preamble(), "the handshake was not relayed");
        assert!(relay.is_clean());
        framer
    }

    fn set_pixel_format() -> Vec<u8> {
        let mut message = vec![0_u8];
        message.extend_from_slice(&[0, 0, 0]);
        message.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        assert_eq!(message.len(), 20);
        message
    }

    fn set_encodings(count: u16) -> Vec<u8> {
        let mut message = vec![2_u8, 0];
        message.extend_from_slice(&count.to_be_bytes());
        for encoding in 0..count {
            message.extend_from_slice(&i32::from(encoding).to_be_bytes());
        }
        message
    }

    fn update_request() -> Vec<u8> {
        let message = vec![3, 1, 0, 0, 0, 0, 3, 2, 2, 1];
        assert_eq!(message.len(), 10);
        message
    }

    fn key_event() -> Vec<u8> {
        vec![4, 1, 0, 0, 0, 0, 0, 65]
    }

    fn pointer_event() -> Vec<u8> {
        vec![5, 1, 1, 0, 0, 2]
    }

    fn cut_text(text: &[u8]) -> Vec<u8> {
        let mut message = vec![6, 0, 0, 0];
        message.extend_from_slice(&i32::try_from(text.len()).unwrap().to_be_bytes());
        message.extend_from_slice(text);
        message
    }

    #[test]
    fn the_version_is_relayed_before_the_security_choice_is_written() {
        // The server sends its security types only after it has read the
        // version, so a framer that waits for the whole handshake deadlocks.
        let mut framer = Framer::new();
        let enabled = framer.push(b"RFB 003.008\n");
        assert_eq!(enabled.control, b"RFB 003.008\n".to_vec());
        assert!(enabled.is_clean());

        let chosen = framer.push(&[1]);
        assert_eq!(chosen.control, vec![1]);

        let shared = framer.push(&[1]);
        assert_eq!(shared.control, vec![1]);
    }

    #[test]
    fn a_version_that_is_not_rfb_breaks_the_stream() {
        let mut framer = Framer::new();
        let relay = framer.push(b"GET / HTTP/1\n");
        assert!(relay.control.is_empty());
        assert_eq!(relay.unknown, Some(UNPLACEABLE));
        assert!(framer.is_broken());
    }

    #[test]
    fn a_shared_flag_that_is_not_a_flag_breaks_the_stream() {
        let mut framer = Framer::new();
        assert!(framer.push(b"RFB 003.008\n").is_clean());
        assert_eq!(framer.push(&[1]).control, vec![1]);
        let relay = framer.push(&[7]);
        assert_eq!(relay.unknown, Some(UNPLACEABLE));
        assert!(framer.is_broken());
    }

    #[test]
    fn the_three_handshake_messages_are_control() {
        for message in [set_pixel_format(), set_encodings(2), update_request()] {
            let mut framer = after_handshake();
            let relay = framer.push(&message);
            assert!(relay.is_clean(), "{message:?} was not relayed whole");
            assert_eq!(relay.control, message);
            assert_eq!(relay.refused, 0);
        }
    }

    #[test]
    fn the_three_input_messages_are_refused() {
        for message in [key_event(), pointer_event(), cut_text(b"hello")] {
            let mut framer = after_handshake();
            let relay = framer.push(&message);
            assert_eq!(relay.refused, 1, "{message:?} was not refused");
            assert!(relay.control.is_empty());
            assert!(relay.unknown.is_none());
        }
    }

    #[test]
    fn a_request_split_across_two_writes_is_relayed_when_it_completes() {
        let message = update_request();
        let mut framer = after_handshake();
        let first = framer.push(&message[..4]);
        assert!(first.control.is_empty(), "a partial message was relayed");
        let second = framer.push(&message[4..]);
        assert_eq!(second.control, message);
        assert!(second.unknown.is_none());
    }

    #[test]
    fn two_messages_in_one_write_are_each_placed() {
        let mut framer = after_handshake();
        let mut bytes = set_encodings(1);
        bytes.extend_from_slice(&update_request());
        let relay = framer.push(&bytes);
        assert_eq!(relay.control, bytes);
        assert_eq!(relay.refused, 0);
    }

    #[test]
    fn an_input_message_after_a_control_message_is_refused_alone() {
        let mut framer = after_handshake();
        let mut bytes = update_request();
        bytes.extend_from_slice(&key_event());
        bytes.extend_from_slice(&set_encodings(0));
        let relay = framer.push(&bytes);
        assert_eq!(relay.refused, 1);
        let mut expected = update_request();
        expected.extend_from_slice(&set_encodings(0));
        assert_eq!(relay.control, expected);
    }

    #[test]
    fn a_set_encodings_count_is_read_before_the_message_ends() {
        let mut framer = after_handshake();
        let relay = framer.push(&set_encodings(3)[..6]);
        assert!(
            relay.control.is_empty(),
            "half an encoding list was relayed"
        );
        assert_eq!(relay.refused, 0);
    }

    #[test]
    fn a_cut_text_length_that_is_negative_breaks_the_stream() {
        let mut framer = after_handshake();
        let relay = framer.push(&[6, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(relay.unknown, Some(6));
        assert!(framer.is_broken());
    }

    #[test]
    fn a_message_above_the_cap_breaks_the_stream() {
        let length = i32::try_from(MAX_MESSAGE).unwrap();
        let mut message = vec![6, 0, 0, 0];
        message.extend_from_slice(&length.to_be_bytes());
        let mut framer = after_handshake();
        let relay = framer.push(&message);
        assert_eq!(relay.unknown, Some(6), "an oversized paste was buffered");
        assert!(framer.is_broken());
    }

    #[test]
    fn an_unknown_message_type_breaks_the_stream_and_never_recovers() {
        let mut framer = after_handshake();
        let relay = framer.push(&[42, 0, 0, 0]);
        assert_eq!(relay.unknown, Some(42));
        assert!(framer.is_broken());

        // The point of breaking rather than skipping: a byte that the classifier
        // cannot place might be the first byte of a key event.
        let later = framer.push(&key_event());
        assert_eq!(later.unknown, Some(UNPLACEABLE));
        assert!(later.control.is_empty());
        assert_eq!(later.refused, 0);
    }

    #[test]
    fn a_broken_stream_refuses_the_handshake_too() {
        let mut framer = after_handshake();
        framer.push(&[7, 0]);
        let relay = framer.push(&set_pixel_format());
        assert!(relay.control.is_empty());
        assert!(relay.unknown.is_some());
    }

    #[test]
    fn no_bytes_is_no_message() {
        let mut framer = Framer::new();
        let relay = framer.push(&[]);
        assert!(relay.is_clean());
        assert!(relay.control.is_empty());
    }
}
