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
| `job.exit` | agent to hub | Exit code or signal, duration, truncation flag |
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

## Fuzz targets

`fuzz/fuzz_targets/envelope.rs` parses hostile bytes. A panic or an accept of an oversized frame is a defect. Run it with `scripts/fuzz.sh envelope 60`.
