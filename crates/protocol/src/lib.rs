//! The wire protocol for the Aerie hub and the Aerie agent.
//!
//! A message travels in an [`Envelope`]. The envelope carries the protocol
//! version, a request identifier, and one [`Payload`]. The payload is
//! adjacently tagged: `type` names the message family and `data` holds the
//! body.
//!
//! Strictness rules:
//!
//! - An unknown field in the envelope or in a body is an error.
//! - An unknown message type is an error.
//! - A frame over [`limits::MAX_FRAME_BYTES`] is an error.
//! - A major version mismatch is an error. A newer minor version is an error,
//!   because the older side does not know the new fields.
//!
//! Every change to a payload type needs a protocol version review.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod enrolment;
pub mod envelope;
pub mod limits;
pub mod messages;
pub mod proposal;
pub mod version;

pub use envelope::{Envelope, Sequence};
pub use messages::Payload;
pub use proposal::{Proposal, gate, parse};
pub use version::{PROTOCOL_VERSION, Version};
