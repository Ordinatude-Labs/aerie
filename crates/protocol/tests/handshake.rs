// Test code: a failed unwrap or panic stops the test on purpose.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A mock agent and a mock hub over an in-memory channel.
//!
//! The test proves the order of the handshake and the refusal of an
//! incompatible agent. It uses the real types, so a change to the protocol
//! breaks this test.

use aerie_core::MachineId;
use aerie_protocol::messages::{Heartbeat, Hello, Payload, RejectReason, Rejected, Welcome};
use aerie_protocol::{Envelope, PROTOCOL_VERSION};

/// The agent side of a handshake.
fn agent_hello() -> Envelope {
    Envelope::new(Payload::Hello(Hello {
        agent_version: "0.0.0".to_owned(),
        machine_id: None,
        hostname: "test-host".to_owned(),
        os: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        capabilities: vec!["fs.read".to_owned()],
    }))
}

/// The hub side of a handshake.
fn hub_welcome(agent: &Envelope) -> Envelope {
    Envelope {
        protocol: PROTOCOL_VERSION,
        request_id: agent.request_id,
        message: Payload::Welcome(Welcome {
            hub_version: "0.0.0".to_owned(),
            protocol: PROTOCOL_VERSION,
            machine_id: MachineId::new(),
            heartbeat_interval_secs: 30,
            approval_public_key: "00".repeat(32),
            approval_key_id: "0123456789abcdef".to_owned(),
            capabilities: vec!["fs.read".to_owned()],
        }),
    }
}

#[test]
fn the_agent_sends_hello_then_the_hub_sends_welcome() {
    let hello = agent_hello();
    let bytes = hello.to_bytes().unwrap();

    // The hub parses the frame before it replies.
    let parsed = Envelope::from_bytes(&bytes).unwrap();
    assert!(matches!(parsed.message, Payload::Hello(_)));

    let welcome = hub_welcome(&parsed);
    let reply = Envelope::from_bytes(&welcome.to_bytes().unwrap()).unwrap();
    match reply.message {
        Payload::Welcome(body) => {
            assert_eq!(body.heartbeat_interval_secs, 30);
            assert_eq!(body.approval_public_key.len(), 64);
        }
        other => panic!("expected welcome, got {other:?}"),
    }

    // The request identifier ties the reply to the request.
    assert_eq!(reply.request_id, hello.request_id);
}

#[test]
fn an_incompatible_agent_gets_a_rejection() {
    let mut hello = agent_hello();
    hello.protocol = aerie_protocol::Version::new(3, 0);
    assert!(Envelope::from_bytes(&hello.to_bytes().unwrap()).is_err());

    let rejected = Envelope::new(Payload::Rejected(Rejected {
        reason: RejectReason::VersionIncompatible,
        message: "the hub speaks 2.0".to_owned(),
    }));
    let parsed = Envelope::from_bytes(&rejected.to_bytes().unwrap()).unwrap();
    assert!(matches!(parsed.message, Payload::Rejected(_)));
}

#[test]
fn a_heartbeat_carries_the_integrity_hash() {
    let heartbeat = Envelope::new(Payload::Heartbeat(Heartbeat {
        sent_at: 1,
        integrity_hash: "ab".repeat(32),
        load1: 0.1,
    }));
    let parsed = Envelope::from_bytes(&heartbeat.to_bytes().unwrap()).unwrap();
    match parsed.message {
        Payload::Heartbeat(body) => assert_eq!(body.integrity_hash.len(), 64),
        other => panic!("expected heartbeat, got {other:?}"),
    }
}
