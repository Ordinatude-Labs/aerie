# Approval grants

Status: draft.

A destructive action needs a human decision. The decision becomes a signed grant that names the exact action. The agent verifies the grant and consumes it once.

Parent: [docs/README.md](../README.md).
Design source: [7.10 Capabilities, destructive actions, and anti-rogue controls](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls).

## Flow

1. The hub classifies the action and builds an `ActionDescriptor`.
2. The hub writes the approval row and shows the full action in the UI.
3. The owner answers: allow once, or deny. R1 also allows a pattern. R2 and R3 do not.
4. R3 needs step-up authentication and the machine name typed by hand.
5. The hub signs a grant. Today the signature is HMAC-SHA256 under a key derived from the master key; the target is an Ed25519 signature under a key only the hub holds ([7.49.72](../plan/implementation-plan.md#74972-the-key-every-machine-held)).
6. The agent verifies the signature, the action hash, the expiry, and the single-use flag. Today it derives the same key from `master.key`; the target is a public key pinned at enrolment.
7. The agent appends the identifier to `used-grants` on its own disk, mode `0600`, before the action starts, so a replay fails on that machine even when the hub cannot see the attempt.
8. The hub and the agent both audit the request, the decision, and the result.

Today the agent must hold the same `master.key` as the hub, because that is
where the MAC key comes from. That is a defect and not a deployment rule: a host that
holds the file signs a grant naming any machine, and the same file opens the store, so
one lost laptop is the whole fleet. It is plan row 97, and the fix is tracked as
[7.49.72](../plan/implementation-plan.md#74972-the-key-every-machine-held). Until that
lands, the rule is: a machine you would not trust with your provider keys must not
receive approved work.

The evidence for row 97: derive the key the way `crates/agent/src/main.rs` does, sign
`(id, "m-2", action_hash, expiry)`, and the hub's `approvals::verify_row` accepts it.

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

What travels on the fleet link is `aerie_protocol::messages::Grant`:

```text
Grant {
  id,        // the approval row in the hub database
  expiry,    // decimal Unix seconds
  signature, // hex HMAC-SHA256 over (id, machine_id, action_hash, expiry)
}
```

The MAC key is derived with HKDF from `master.key`, salt `aerie approval
signature`, info `approval-grant-hmac-v1` (`crates/store/src/approvals.rs` and
`crates/store/src/kdf.rs`). The machine identifier is inside the MAC, so a grant the
hub signed for one machine does not verify on another. The qualifier is row 97: a
holder of the derived key signs whatever it likes, and every agent is such a holder.

`aerie_policy::grant::ApprovalGrant` is a separate Ed25519 type. It is built for
`FsWrite`, `FsPatch`, `FsPersistApply`, `FsPersistRevert`, and capture, and no live
path signs or verifies one yet. The `hub_keys` table it needs is created by migration
0001 and never written, so the approval public key the hub sends in a welcome is all
zeros and `crates/agent/src/transport.rs` checks its shape and ignores it. Story
7.49.72 makes this type the live path.

### Target: the agent verifies and cannot sign

| Part | Holds | Can do |
|---|---|---|
| Hub | Ed25519 private key, sealed with the master key in `hub_keys` | Sign a grant for one action on one machine |
| Agent | The public key, pinned at enrolment | Verify a grant, and nothing else |
| Store | One `hub_keys` row per signing key: identifier, public half, created and retired times | Keep an old public half after a rotation until its last grant expires |

Two consequences follow, and both remove work rather than add it. A stolen machine has
no key to rotate, because it never held one: revocation is the machine row. And the
agent no longer needs `master.key`, so `crates/agent/src/container.rs` no longer has to
refuse a working directory that contains the data directory to keep the key out of a
container — it still refuses that mount, for the data directory's own sake.

Protocol 1.4 carries the signing key identifier, so a mismatch is a version refusal and
not a signature that verifies against nothing.

## Verification rules

The agent refuses a grant when:

- the machine identifier differs;
- the action hash differs;
- the expiry is not in the future;
- the signature does not verify under the derived key;
- the identifier was already used.

The single-use record is `crates/agent/src/pty.rs::record_grant`, which reads the
file and appends to it under one lock. `aerie_policy::grant::GrantLedger` is an
in-memory set for the Ed25519 type and is not on the live path.

Tests: `grant::tests::valid_grant_verifies`, `grant::tests::tampered_body_is_refused`, `grant::tests::bad_signature_is_refused`, `grant::tests::malformed_signature_hex_is_refused`, and the `record_grant` tests in `crates/agent/src/pty.rs`.

## What cannot approve

- The model.
- The agent.
- An API key.
- An MCP server or a plugin.
- A GET request or a one-click chat link.

Only the authenticated UI or the desktop app approves, with a POST and a CSRF token.

## Gaps for later phases

- Nonce consumption is a Phase 1 storage item. Phase 0 has the signed type and the checks that do not need storage.
- Step-up authentication is Phase 4.
- WebAuthn signature over the action hash for high-assurance machines is Phase 4.
- Key rotation with an old-key signature is Phase 10, and 7.49.72 is what makes it possible: a key identifier on the grant is the first prerequisite.
- Ed25519 grants are 7.49.72. The HMAC grant is the live mechanism until then, and row 97 is why it has to go.
