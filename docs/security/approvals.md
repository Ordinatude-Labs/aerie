# Approval grants

Status: current as of 2026-12-22, internal review only; no external review yet.

A destructive action needs a human decision. The decision becomes a signed grant that names the exact action. The agent verifies the grant and consumes it once.

Parent: [docs/README.md](../README.md).
Design source: [7.10 Capabilities, destructive actions, and anti-rogue controls](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls).

## Flow

1. The hub classifies the action and builds an `ActionDescriptor`.
2. The hub writes the approval row and shows the full action in the UI.
3. The owner answers: allow once, or deny. R1 also allows a pattern. R2 and R3 do not.
4. The design gives R3 step-up authentication and a typed machine name; those UI steps are not built yet (see the gaps below).
5. The hub signs the grant body with its Ed25519 approval key, whose private half is sealed with the master key in `hub_keys`.
6. The agent verifies the signature with the public key it pinned at enrolment, then the machine, the action hash, the expiry, and the single-use flag.
7. The agent appends the identifier to `used-grants` on its own disk, mode `0600`, before the action starts, so a replay fails on that machine even when the hub cannot see the attempt.
8. The hub and the agent both audit the request, the decision, and the result.

The agent holds **no private key**. It used to hold `master.key`, and with it the ability
to sign a grant for any machine and to open every sealed row on the fleet; that was plan
row 97, and [7.49.72](../plan/implementation-plan.md#74972-the-key-every-machine-held) is
the change that removed it. A machine that receives approved work now holds one public key
and one store, and losing it costs that machine.

A timeout is a deny. The default is 5 minutes for R2 and 2 minutes for R3.

## Action descriptor

The descriptor holds every fact that changes the effect of the action:

| Field | Why it is covered by the hash |
|---|---|
| `machine_id` | An approval for one machine must not run on another. |
| `user_id` | The owner is part of the record. |
| `tool` | A different tool is a different action. |
| `arguments` | The command, the path, or the diff is the action. |
| `cwd` | A relative path means something else in another directory. |
| `env_hash` | A changed environment changes the effect. |
| `network_policy` | Network access changes the effect. |
| `risk_class` | A reclassification must not reuse an old grant. |
| `nonce` | A replay must fail. |
| `requested_at` | The record has a time. |

The hash is the SHA-256 of the canonical JSON. Canonical JSON sorts object keys, removes whitespace, and writes numbers in one form. Test: `action::tests::argument_key_order_does_not_change_the_hash`.

## Grant

What travels on the fleet link is `aerie_policy::grant::ApprovalGrant`:

```text
ApprovalGrant {
  body: GrantBody {
    approval_id, machine_id, action_hash, approver_user_id, nonce, expires_at, single_use
  },
  signature, // hex Ed25519 over the SHA-256 of the canonical body
  key_id,    // the hub key that signed it
}
```

The canonical body sorts object keys, removes whitespace, and writes numbers in one form.
Test: `action::tests::argument_key_order_does_not_change_the_hash` and
`grant::tests::valid_grant_verifies`.

The key pair is created on first use by `crates/store/src/hub_keys.rs`. The private half is
sealed with the master key before it is written, so a copy of the database alone cannot
sign. The public half is what the welcome carries and what the agent pins in
`<data-dir>/approval-key.json`. The machine identifier is inside the body, so a grant for
one machine does not verify on another even though every agent verifies with the same key.

`hub_keys.valid_until` retires a key: it signs nothing new and its public half stays, so a
grant issued before a rotation verifies until it expires. `key_id` is the first 16 hex
characters of the SHA-256 of the public key. `aerie-hub approval-key list` prints each key
with its state and public half, `aerie-hub approval-key retire <id>` stops a key from
signing and prints the identifier of its replacement, and `aerie-agent check` prints the
identifier a machine pinned. Those two lines are what an operator compares after a
rotation.

### Target: the agent verifies and cannot sign

| Part | Holds | Can do |
|---|---|---|
| Hub | Ed25519 private key, sealed with the master key in `hub_keys` | Sign a grant for one action on one machine |
| Agent | The public key, pinned at enrolment | Verify a grant, and nothing else |
| Store | One `hub_keys` row per key: identifier, public half, created and retired times | Keep an old public half after a rotation until its last grant expires |

Two consequences follow, and both remove work rather than add it. A stolen machine has no
key to rotate, because it never held one: revocation is the machine row. And the agent no
longer needs `master.key`, so `crates/agent/src/container.rs` no longer has to refuse a
working directory that contains the data directory to keep the key out of a container — it
still refuses that mount, for the data directory's own sake.

A welcome that offers a different key is refused with `re-enrol the machine to trust a new
hub`, so replacing the hub is one explicit act per machine. A hub with no key sends two
empty strings; the agent pins nothing and refuses every R2 and R3 job. A key that is a
small-order point is refused, because a signature under one can be produced by anybody —
plan row 99.

The protocol version is 2.0. The grant payload changed type rather than growing a field, so
the major number moved and the two sides refuse each other at the hello.

## Verification rules

The agent refuses a grant when:

- the machine identifier differs;
- the action hash differs;
- the expiry is not in the future;
- the signature does not verify under the pinned hub key;
- the identifier was already used.

The single-use record is `crates/agent/src/pty.rs::record_grant`, which reads the
file and appends to it under one lock. `aerie_policy::grant::GrantLedger` is an
in-memory set for the Ed25519 type and is not on the live path.

Tests: `grant::tests::valid_grant_verifies`, `grant::tests::tampered_body_is_refused`, `grant::tests::bad_signature_is_refused`, `grant::tests::malformed_signature_hex_is_refused`, and the `record_grant` tests in `crates/agent/src/pty.rs`.

## The budget

An approval flow has one failure mode that no signature fixes: an owner who has learned to
click. The budget is the control for it.

| Rule | Default | Effect |
|---|---|---|
| Approvals per hour | 6 | The seventh is refused with the count and the way past it |
| Denials of one action | 3 | The hub stops asking about that exact command for an hour |
| Same action approved twice | — | The next approval prints a line suggesting a policy rule instead |

`aerie-hub approve --budget <n>` changes the count for one call, and `--budget 0` means no
budget. `--over-budget` proceeds anyway and writes `approval.over_budget` with the counts, so
the exception has a name in the chain. `aerie-hub deny --machine <m> -- <argv>` records the
refusal as `approval.denied`, which is what the denial rule counts.

The budget counts `approval.issued` rows in the audit chain, and `approvals::issue` writes
that row itself. A caller that issued an approval without the record would make the budget
wrong, which is why the row is not the caller's job.

The suggestion is a suggestion and not a mechanism: a narrow standing grant is a policy rule
in the bundle, and this build prints the line without writing the rule. A grant that a tool
creates for itself is the thing this page exists to prevent.

## What cannot approve

- The model.
- The agent.
- An API key.
- An MCP server or a plugin.
- A GET request or a one-click chat link.

Only the authenticated UI or the desktop app approves, with a POST and a CSRF token.

## Gaps for later phases

- Nonce consumption is built. The `approvals` row stores the nonce and is consumed once (`approvals::consume`, migration 0047), and the agent appends each spent grant identifier to `used-grants` (mode `0600`). The in-memory `GrantLedger` is not on the live path.
- Step-up authentication is built only for a fleet release: `fleet release --approval <id>` requires an unconsumed approval for the exact action (`crates/hub/src/admin.rs`). R3 approval step-up with TOTP or WebAuthn and a typed machine name is not built.
- WebAuthn signature over the action hash for high-assurance machines is not built; passkey WebAuthn in this build verifies a master-key unlock assertion only (`crates/store/src/passkey.rs`).
- Key rotation with an old-key signature is Phase 10. `hub_keys::retire` and the `key_id` on the grant are the first two pieces, and both are built.
