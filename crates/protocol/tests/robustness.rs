//! The envelope parser under generated input.
//!
//! The fuzz targets in `fuzz/` need a nightly toolchain, and this host has none,
//! so a fuzz run has never happened here. This test is the stable-toolchain
//! stand-in: it generates a few thousand inputs from a fixed seed and states the
//! property that matters. The parser may accept an input or refuse it. It may
//! not panic, and it may not accept something that fails to serialise again.
//!
//! The seed is fixed, so a failure is reproducible. The generator is a small
//! linear congruential sequence and not a dependency, because a property test
//! should not add a crate to the graph for one file.
//!
//! This is not a replacement for the fuzz targets. It covers the parser's
//! behaviour on structured garbage and does not attempt coverage guidance.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use aerie_protocol::{Envelope, PROTOCOL_VERSION};

/// The number of generated inputs.
const CASES: usize = 4_000;

/// The largest input that the generator builds.
const MAX_INPUT: usize = 512;

/// A deterministic sequence of bytes.
///
/// The constants are the ones from the classic 32-bit generator, so the sequence
/// is short and reproducible without a dependency.
struct Sequence(u32);

impl Sequence {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0
    }

    /// Returns a number below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next() as usize) % bound
    }
}

/// The bytes that appear in a JSON document, so most inputs are near-valid.
const ALPHABET: &[u8] = b"{}[]\":,.0123456789abcdefghijklmnopqrstuvwxyz \\/-_";

/// Builds one input. A third of them are raw bytes and the rest come from the
/// alphabet, so the parser is tested on both shapes.
fn generate(sequence: &mut Sequence) -> Vec<u8> {
    let length = sequence.below(MAX_INPUT);
    let raw = sequence.below(3) == 0;
    let mut bytes = Vec::with_capacity(length);
    for _ in 0..length {
        let byte = if raw {
            (sequence.next() & 0xff) as u8
        } else {
            ALPHABET[sequence.below(ALPHABET.len())]
        };
        bytes.push(byte);
    }
    bytes
}

/// Builds an input that is a valid envelope with one field replaced.
///
/// A mutation of a document that parses reaches deeper into the parser than
/// random bytes do, which is the case a fuzz run finds first.
fn mutate(sequence: &mut Sequence, base: &str) -> Vec<u8> {
    let mut bytes = base.as_bytes().to_vec();
    let changes = 1 + sequence.below(4);
    for _ in 0..changes {
        if bytes.is_empty() {
            break;
        }
        let index = sequence.below(bytes.len());
        match sequence.below(3) {
            0 => {
                bytes.remove(index);
            }
            1 => bytes.insert(index, ALPHABET[sequence.below(ALPHABET.len())]),
            _ => bytes[index] = (sequence.next() & 0xff) as u8,
        };
    }
    bytes
}

#[test]
fn the_parser_refuses_or_accepts_and_never_panics() {
    // The base has to parse on its own, or every mutation of it is refused for
    // the same reason and the second half of the test proves nothing.
    let base = format!(
        r#"{{"protocol":{{"major":{},"minor":{}}},"request_id":"00000000-0000-4000-8000-000000000000","message":{{"type":"heartbeat","data":{{"sent_at":0,"integrity_hash":"00","load1":0.0}}}}}}"#,
        PROTOCOL_VERSION.major, PROTOCOL_VERSION.minor
    );
    let parsed_base = Envelope::from_bytes(base.as_bytes())
        .expect("the base envelope does not parse, so the mutations prove nothing");
    assert_eq!(parsed_base.protocol, PROTOCOL_VERSION);
    let mut sequence = Sequence(0x5eed_1234);
    let mut accepted = 0_usize;
    let mut refused = 0_usize;

    for case in 0..CASES {
        // Three shapes: raw and alphabet garbage, a mutation of a document that
        // parses, and a well-formed document with random field values. The third
        // is what gives the parser something to accept, and a test that only
        // feeds it garbage proves only that the parser refuses garbage.
        let input = match case % 3 {
            0 => generate(&mut sequence),
            1 => mutate(&mut sequence, &base),
            _ => {
                let major = sequence.below(3);
                let minor = sequence.below(3);
                format!(
                    r#"{{"protocol":{{"major":{major},"minor":{minor}}},"request_id":"00000000-0000-4000-8000-000000000000","message":{{"type":"heartbeat","data":{{"sent_at":{},"integrity_hash":"00","load1":0.0}}}}}}"#,
                    sequence.below(10_000)
                )
                .into_bytes()
            }
        };

        // The property: a refusal is fine and a panic is not. The match is
        // exhaustive on purpose, so a new outcome cannot be added silently.
        match Envelope::from_bytes(&input) {
            Ok(envelope) => {
                accepted += 1;
                // An accepted envelope must serialise again, and the bytes must
                // parse to the same value, because the hub re-encodes what it
                // reads.
                let bytes = envelope.to_bytes().unwrap();
                let again = Envelope::from_bytes(&bytes).unwrap();
                assert_eq!(again, envelope, "case {case} did not round-trip");
            }
            Err(_) => refused += 1,
        }
    }

    // A generator that only produces refusals proves nothing about the parser,
    // so the test states that both outcomes happened.
    assert_eq!(accepted + refused, CASES);
    assert!(refused > 0, "every generated input was accepted");
    assert!(
        accepted > 0,
        "no generated input was accepted, so the parser was never exercised"
    );
}

#[test]
fn an_input_over_the_frame_limit_is_refused_without_reading_it() {
    let huge = vec![b'{'; aerie_protocol::limits::MAX_FRAME_BYTES + 1];
    let error = Envelope::from_bytes(&huge).unwrap_err();
    assert_eq!(error.code(), "protocol", "{error}");
}
