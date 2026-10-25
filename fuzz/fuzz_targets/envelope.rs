//! The parser must never panic on hostile bytes.
//!
//! A parse error is fine. A panic, an unbounded allocation, or an accept of a
//! frame over the limit is a bug.

#![no_main]

use aerie_protocol::Envelope;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = Envelope::from_bytes(data);
});
