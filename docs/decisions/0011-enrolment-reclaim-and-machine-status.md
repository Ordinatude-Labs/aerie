# 0011. A failed enrolment is reclaimed, and a machine starts pending

Status: draft. 2026-10-25.

Parent: [docs/README.md](../README.md).

## Context

The hub must generate the machine secret, and it takes the machine facts from
`hello`, so the hub commits the machine row before the agent can read the
receipt. If the agent fails between those two points — a crash, a closed socket,
a full disk — the hub has a machine row, a spent token, and no agent.

The first version left that row in the fleet forever and forced the operator to
revoke it and issue a new token. A retry with the same token created a second
row, because the token was spent.

Two questions follow. How does the hub know that a retry is the same
installation and not a second one? And how does it know the row was never used?

## Decision

1. The agent keeps a random 16-byte identifier in `enrolment-attempt` in its data
   directory, mode `0600`, and sends it in the credential:
   `Aerie-Enrol <token>:<attempt>`. The hub stores it on the machine row.
2. When the token is spent, the hub may reclaim the row that the same attempt
   created, if the row is still `pending`, has no `last_seen`, and the token was
   used within 300 seconds. The reclaim rotates the secret and returns the same
   machine row.
3. A new machine is created `pending`. Only a session that presents a machine
   secret sets `active` and updates `last_seen`. The enrolment connection does
   neither.
4. `machine prune --older-than <secs>` revokes a machine that enrolled and never
   connected.

## Consequences

- A retry after a crashed enrolment produces one machine row, not two, and does
  not need a new token.
- The reclaim rotates the secret, so a retry never leaves two live keys.
- A machine that has ever been seen alive cannot be reclaimed, so a working
  machine is never silently re-keyed.
- The window is bounded, so the token stays one-time in practice: after five
  minutes it is simply spent.
- A fleet view can tell "enrolled but never came back" from "in use", which is
  the difference between a mistake and something worth looking at.

## Alternatives

- Derive the attempt from the token and the host name: tried, and it failed in
  the end-to-end test, because the agent read the `HOSTNAME` environment variable
  while the test client read the kernel name. An identity that two processes
  must agree on has to be stored.
- Keep the plaintext secret on the hub so a retry can return the same one: turns
  a database leak into a fleet compromise.
- Two-phase enrolment with a confirm message: correct, and more moving parts
  than a first fleet needs. The status split gives most of the benefit.

## References

- Plan 7.2, 7.49.2, 7.49.6.
- `crates/store/src/enrolment.rs`, `crates/hub/src/transport.rs`,
  `crates/agent/src/transport.rs`.
