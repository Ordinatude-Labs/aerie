# Agent

Status: partial. The local runner, the policy gate, and the locked file operations work. The hub transport, terminals, and egress control are open.

The agent is a single binary on each machine. It runs jobs and terminals, reads and writes files, and applies the local policy. It cross-compiles for Linux, Windows, FreeBSD, and macOS.

Parent: [docs/README.md](../README.md).

## Design source

- [7.2 Agent crate](../plan/implementation-plan.md#72-agent-crate)
- [7.14 Approved persistence changes](../plan/implementation-plan.md#714-approved-persistence-changes)
- [7.25 Direct LAN connections with mutual TLS](../plan/implementation-plan.md#725-direct-lan-connections-with-mutual-tls)
- [7.48 Audit response](../plan/implementation-plan.md#748-audit-response-2026-10-25)
- [7.49 Findings from the Phase 1 build](../plan/implementation-plan.md#749-findings-from-the-phase-1-build)

## Command line

| Command | Effect |
| --- | --- |
| `aerie-agent check` | Checks the config, the data directory mode, and the policy bundle. |
| `aerie-agent explain -- <argv>` | Prints the classification and the decision. Runs nothing. |
| `aerie-agent run -- <argv>` | Classifies, authorises, runs, and records the job. |

`run` also takes `--timeout` in seconds, default 300.

## The job runner

The runner takes an argument vector. It never takes a shell string, so there is
no second parse and no quoting to get wrong.

The order is fixed:

1. The classifier assigns a risk class. A hard deny stops the job here.
2. The engine decides on the class and the capability. A class that always needs
   an approval is refused, because this build has no approval channel. The
   refusal is a `PolicyDenied` error and no row is written.
3. The agent records its own machine row when it is not known yet, then creates
   the job row with the real risk class.
4. The process starts in its own group. The environment is cleared and holds
   only `PATH` and `HOME`.
5. The output streams to the store as it arrives. A timeout kills the whole
   process group.
6. The job row takes the final status, the exit code, and the signal.

The agent never passes its own secret or a provider key to a job.

## Output storage

The first 256 KiB of each stream stays in the row. Beyond that, the bytes go to
a per-job file and the row keeps the offset and the chunk hash. One spilled
stream is capped at 64 MiB, and the oldest bytes are dropped first. A chunk is
never split across the boundary, so a row is either inline or spilled.

The value of the whole stream is a hash chain over the chunk hashes. The chain
can extend as chunks arrive, so the agent does not hold the whole stream in
memory.

## File operations

A file write takes an exclusive lock, compares the expected hash under the lock,
writes a temporary file in the same directory, syncs it, and renames it over the
target. A stale hash fails the write and leaves the file unchanged. A symbolic
link target is refused, so a write cannot escape an allowed root through a link.

## Open items

- The hub transport. Enrolment tokens and the outbound WebSocket land next.
- Terminals.
- The network namespace and the nftables default deny.
- The approval channel, which turns the current refusal into a signed grant.
