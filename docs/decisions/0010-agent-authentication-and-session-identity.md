# 0010. Agent authentication in a header, one session per machine

Status: draft. 2026-10-25.

Parent: [docs/README.md](../README.md).

## Context

The agent dials the hub. The hub must decide three things before it trusts a
frame: is this a machine that may connect, which machine is it, and is this
frame fresh.

The message layer is a poor place for a secret. Every body struct derives
`Debug` and `Serialize`, so a secret field would eventually reach a log or a
serialized test fixture. `aerie-core` has a secret wrapper with no `Display` and
no `Serialize` for that reason.

The hub stores only a hash of the machine secret, so a challenge-response scheme
would need the plaintext secret on the hub. That is a worse trade than sending
the secret over an encrypted channel.

## Decision

- The credential is an `Authorization` header on the WebSocket upgrade:
  `Aerie-Enrol <token>` or `Aerie <machine-id>:<secret>`.
- A missing or malformed header is a `401` before the upgrade completes.
- The hub enrols only after it reads `hello`, so a token is never spent by a
  client that does not identify itself, and the machine facts come from the
  agent rather than from a query string.
- The one frame that carries a secret is the enrolment receipt. It is not an
  envelope, its `Debug` prints `[redacted]`, and the hub keeps no plaintext.
- A machine has one session. A second connection takes the slot and marks the
  earlier session stale, which ends on its next frame.
- A session remembers the last 64 request identifiers and drops a repeat.
- A plaintext listener refuses a non-loopback address unless the operator passes
  `--allow-remote`.

## Consequences

- The message layer stays free of secrets, and the compile-time protection of
  the secret wrapper still holds.
- A machine cannot be connected twice, so a stolen secret cannot run silently
  beside the real agent: the real agent's next frame ends its own session, and
  the reconnect shows up in the log as a replaced session.
- The replay window is small on purpose. It catches an accident, not a patient
  attacker. The secret and the tailnet are the real controls.
- The token is spent at enrolment, so a client that fails after the hub enrols
  leaves an orphan row. The operator revokes it. A later slice should add a
  "did my enrolment land" query.

## Alternatives

- Challenge-response with an HMAC: needs the plaintext secret on the hub, which
  turns a database leak into a fleet compromise.
- A public-key handshake per machine: correct, and the natural move once Phase 2
  issues certificates. It is more machinery than a first slice needs.
- The credential in the first protocol message: it forces a secret into a type
  that derives `Debug`.

## References

- Plan 7.1, 7.2, 7.49.
- `crates/hub/src/transport.rs`, `crates/agent/src/transport.rs`,
  `crates/protocol/src/enrolment.rs`.
