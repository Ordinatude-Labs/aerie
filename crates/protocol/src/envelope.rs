//! The envelope and the sequence counter.

use aerie_core::{AerieError, RequestId, Result};
use serde::{Deserialize, Serialize};

use crate::messages::Payload;
use crate::version::{PROTOCOL_VERSION, Version};

/// One protocol message with its routing fields.
///
/// The JSON shape is:
///
/// ```json
/// {"protocol":{"major":1,"minor":0},"request_id":"...","message":{"type":"heartbeat","data":{}}}
/// ```
///
/// The `message` object is adjacent-tagged: `type` names the family and `data`
/// holds the body. The envelope, the body, and the family name are all strict.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    /// The protocol version of the sender.
    pub protocol: Version,
    /// Correlates a request with its response. The sender picks the value.
    pub request_id: RequestId,
    /// The message body.
    pub message: Payload,
}

impl Envelope {
    /// Wraps a payload in an envelope that speaks [`PROTOCOL_VERSION`].
    #[must_use]
    pub fn new(payload: Payload) -> Self {
        Self {
            protocol: PROTOCOL_VERSION,
            request_id: RequestId::new(),
            message: payload,
        }
    }

    /// Encodes the envelope as JSON bytes.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Protocol`] on a serialization failure.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| AerieError::Protocol(e.to_string()))
    }

    /// Decodes an envelope from JSON bytes.
    ///
    /// The length is checked before the parse. An unknown field, an unknown
    /// type, or an incompatible version is an error.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Protocol`] when the frame is too large, is not
    /// valid JSON, holds an unknown field, or speaks an incompatible version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        crate::limits::check_frame_len(bytes.len())?;
        let envelope: Self = serde_json::from_slice(bytes)
            .map_err(|e| AerieError::Protocol(format!("invalid envelope: {e}")))?;
        if !PROTOCOL_VERSION.is_compatible_with(&envelope.protocol) {
            return Err(AerieError::Protocol(format!(
                "unsupported protocol version {}, this build speaks {PROTOCOL_VERSION}",
                envelope.protocol
            )));
        }
        Ok(envelope)
    }
}

/// A monotonically increasing sequence number for output chunks.
///
/// The receiver uses it to detect a gap. A gap is an error, not a warning:
/// the receiver stops the job.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Sequence(u64);

impl Sequence {
    /// Creates a sequence at a given value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the next value.
    #[must_use]
    pub const fn next(&self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Returns the inner value.
    #[must_use]
    pub const fn value(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{Heartbeat, Hello};

    fn heartbeat() -> Payload {
        Payload::Heartbeat(Heartbeat {
            sent_at: 1,
            integrity_hash: "00".to_owned(),
            load1: 0.5,
        })
    }

    fn frame(text: &str) -> Vec<u8> {
        text.as_bytes().to_vec()
    }

    #[test]
    fn round_trip() {
        let envelope = Envelope::new(heartbeat());
        let bytes = envelope.to_bytes().unwrap();
        let back = Envelope::from_bytes(&bytes).unwrap();
        assert_eq!(back, envelope);
    }

    #[test]
    fn shape_is_documented() {
        let text = String::from_utf8(Envelope::new(heartbeat()).to_bytes().unwrap()).unwrap();
        // The shape is pinned as text and not derived from the constant: a bump that changes the
        // wire is meant to fail here, and a test that read the constant would agree with whatever
        // the constant said.
        assert!(
            text.starts_with(r#"{"protocol":{"major":2,"minor":4},"request_id":""#),
            "{text}"
        );
        assert!(text.contains(r#""message":{"type":"heartbeat","data":"#));
    }

    #[test]
    fn unknown_envelope_field_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","surprise":1,"message":{{"type":"heartbeat","data":{{"sent_at":1,"integrity_hash":"00","load1":0.1}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(&frame(&text)).is_err());
    }

    #[test]
    fn unknown_body_field_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","message":{{"type":"heartbeat","data":{{"sent_at":1,"integrity_hash":"00","load1":0.1,"surprise":2}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(&frame(&text)).is_err());
    }

    #[test]
    fn unknown_type_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":1,"minor":0}},"request_id":"{}","message":{{"type":"self_destruct","data":{{}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(&frame(&text)).is_err());
    }

    #[test]
    fn incompatible_version_is_refused() {
        let text = format!(
            r#"{{"protocol":{{"major":3,"minor":0}},"request_id":"{}","message":{{"type":"heartbeat","data":{{"sent_at":1,"integrity_hash":"00","load1":0.1}}}}}}"#,
            RequestId::new()
        );
        assert!(Envelope::from_bytes(&frame(&text)).is_err());
    }

    #[test]
    fn oversized_frame_is_refused_before_parse() {
        let bytes = vec![b'{'; crate::limits::MAX_FRAME_BYTES + 1];
        assert!(Envelope::from_bytes(&bytes).is_err());
    }

    #[test]
    fn hello_round_trips_with_capabilities() {
        let payload = Payload::Hello(Hello {
            agent_version: "0.0.0".to_owned(),
            machine_id: None,
            hostname: "host".to_owned(),
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            capabilities: vec!["fs.read".to_owned()],
        });
        let bytes = Envelope::new(payload).to_bytes().unwrap();
        Envelope::from_bytes(&bytes).unwrap();
    }

    #[test]
    fn sequence_advances() {
        let seq = Sequence::new(0);
        assert_eq!(seq.next().value(), 1);
        assert_eq!(Sequence::new(u64::MAX).next().value(), u64::MAX);
    }
}
