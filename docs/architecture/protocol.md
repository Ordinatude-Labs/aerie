# Wire protocol

Status: draft.

The protocol carries typed messages between the hub and one agent. It is strict: an unknown field, an unknown type, or a bad version stops the connection.

Parent: [docs/README.md](../README.md).
Design source: [7.1 Protocol crate](../plan/implementation-plan.md#71-protocol-crate).
Code: `crates/protocol`.

## Frame

```json
{
  "protocol": { "major": 1, "minor": 0 },
  "request_id": "3f1c...",
  "message": { "type": "heartbeat", "data": { "sent_at": 1760000000, "integrity_hash": "ab12...", "load1": 0.4 } }
}
```

- `protocol` is the sender version. A different major number fails. A newer minor number also fails, because the older side does not know the new fields.
- `request_id` correlates a request with its response.
- `message.type` names the family. `message.data` holds the body.
- Every body struct rejects an unknown field.
- The envelope rejects an unknown field.

Tests: `envelope::tests::unknown_envelope_field_is_refused`, `envelope::tests::unknown_body_field_is_refused`, `envelope::tests::unknown_type_is_refused`, `envelope::tests::incompatible_version_is_refused`.

## Connection and authentication

The connection is the transport, not a message family. The rules are:

- The agent dials out. The hub never dials an agent, so a network position that
  an attacker holds cannot open a port that does not exist.
- The credential is an `Authorization` header on the upgrade request:
  - `Aerie-Enrol <one-time-token>:<attempt>` for the first connection, where
    `attempt` identifies the installation so a retry can reclaim a failed
    enrolment. See ADR 0011;
  - `Aerie <machine-id>:<machine-secret>` for every later connection.
- A missing or malformed header is refused with `401` before the upgrade
  completes.
- After the upgrade the agent sends `hello`. The hub then enrols the machine or
  verifies the secret, and refuses with `rejected` before it sends anything else.
- On enrolment only, the hub sends one receipt frame before `welcome`. The
  receipt holds the machine identifier and the new secret. It is the only frame
  that carries a secret, its `Debug` form prints `[redacted]`, and the hub keeps
  no copy of the plaintext.
- Then `welcome`, then `heartbeat` frames. The hub closes a session that misses
  three intervals.
- An enrolment leaves the machine `pending`. A later connection that presents
  the machine secret sets it `active` and updates `last_seen`.

Why the secret crosses the wire in a header and a receipt frame rather than in
the message layer: the message layer derives `Debug` and `Serialize` everywhere,
so a secret there would eventually reach a log. The receipt type in
`crates/protocol/src/enrolment.rs` hand-writes `Debug` for that reason.

## Session identity and replay

A machine has at most one session. A second connection takes the slot and marks
the earlier one stale; the stale session ends on its next frame. The registry also
remembers the last 64 request identifiers of a session and drops a repeat.

This closes an accident and a naive replay. It is not the whole defence: the
secret is what proves the machine, and the tailnet is what proves the network.

## Transport security

This phase is plaintext on loopback. The listener refuses a non-loopback address
unless the operator passes `--allow-remote`, so a plaintext port is never exposed
by accident. The guided installer issues certificates in Phase 2, and TLS 1.3 with
a private CA replaces this.

## Output numbering

`job.output.seq` is per stream, not per job. Both streams start at zero and
increase by one. A chunk that is not the next number for its stream is refused,
so a gap is detected at the moment it would be stored rather than at the end. A
job with a gap is marked incomplete and is not reported as a clean run, even when
its exit code is zero.

## Limits

| Limit | Value |
|---|---|
| Largest frame | 8 MiB |
| Largest output or terminal chunk | 64 KiB |
| Smallest chunk | 16 KiB |
| Largest single file read | 16 MiB |
| Largest environment map | 128 entries |

The length is checked before the parse. Test: `envelope::tests::oversized_frame_is_refused_before_parse`.

## Message families

| Family | Direction | Body |
|---|---|---|
| `hello` | agent to hub | Version, host facts, capability names |
| `welcome` | hub to agent | Assigned machine ID, heartbeat interval, pinned approval key |
| `rejected` | hub to agent | Reason and message |
| `heartbeat` | agent to hub | Time, integrity hash, load |
| `stats` | agent to hub | CPU, memory, disk, uptime |
| `job.start` | hub to agent | Argument vector, cwd, environment, timeout, network policy, risk class, approval |
| `job.started` | agent to hub | Process ID and start time |
| `job.output` | agent to hub | Sequence number, stream, chunk |
| `job.exit` | agent to hub | Exit code or signal, duration, truncation flag, and the machine's reason when it refused the job |
| `job.cancel` | hub to agent | Reason |
| `pty.open`, `pty.opened`, `pty.input`, `pty.output`, `pty.resize`, `pty.close` | both | Terminal identifier, size, chunk |
| `fs.read`, `fs.read_result` | both | Path, size, hash, contents |
| `fs.write`, `fs.patch` | hub to agent | Path, contents or diff, expected hash, approval |
| `fs.list`, `fs.entry`, `fs.stat`, `fs.stat_result`, `fs.search` | both | Path and metadata |
| `fs.persist.plan`, `fs.persist.apply`, `fs.persist.revert` | hub to agent | Plan, plan hash, approval |
| `capture.start`, `capture.frame`, `capture.stop`, `capture.list_windows` | both | Scope, frames, sensitivity flag |
| `approval.request`, `approval.decision` | hub to agent | Descriptor, hash, risk class, grant |
| `mcp.list`, `mcp.call` | hub to agent | Server, tool, arguments |
| `agent.update`, `agent.restart` | hub to agent | Signed manifest, reason |

## Encoding

A chunk travels as hex in `data_hex`. Hex needs no dependency and cannot be confused with a file name. The cost is 2 bytes for each byte. Phase 1 reviews the choice and may switch to base64 if the size matters.

## Sequence numbers

Every output and terminal chunk carries a sequence number. The receiver stops the job on a gap. It does not pad, sort, or ignore.

## Version policy

- A new field, a new message, or a changed meaning needs a new version.
- A change that removes or renames a field needs a new major number.
- An agent and a hub exchange the version in `hello` and `welcome` before any work.

The current version is **2.0**. Version 1.1 added the optional approval grant to
`job.start`, 1.2 added the optional reason to `job.exit`, and 1.3 added the optional
container request to `job.start`. Every field is additive: an older peer never reads
a field it does not know, and a newer peer treats a missing one as absent.

A container request is a request, not an instruction. The agent owns the runtime and
the image allowlist, so an image it has not allowed is refused on the machine. A hub
that speaks 1.3 and an agent that speaks 1.2 exchange the rest of the job normally and
the job runs as a process.

Version 2.0 replaces the `grant` field of `job.start` and `pty.open` with the Ed25519
`ApprovalGrant`, and adds `approval_key_id` to `welcome`. That is a replacement and not
an addition, so the major number moved: a 1.x agent and a 2.x hub refuse each other at
the hello, which is a clear error, instead of failing mid-session on a frame neither can
parse. See [docs/security/approvals.md](../security/approvals.md).

## Fuzz targets

`fuzz/fuzz_targets/envelope.rs` parses hostile bytes. A panic or an accept of an oversized frame is a defect. Run it with `scripts/fuzz.sh envelope 60`.
