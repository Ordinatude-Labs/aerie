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
5. The hub signs a grant with an HMAC-SHA256 key derived from the master key.
6. The agent derives the same key, and verifies the signature, the action hash, the expiry, and the single-use flag.
7. The agent appends the identifier to `used-grants` on its own disk, mode `0600`, before the action starts, so a replay fails on that machine even when the hub cannot see the attempt.
8. The hub and the agent both audit the request, the decision, and the result.

The agent must hold the same `master.key` as the hub, because that is where the
MAC key comes from. That is a deployment rule and not a detail: see
[7.10](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls).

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
`crates/store/src/kdf.rs`). The machine identifier is inside the MAC, so a grant
for one machine does not verify on another.

`aerie_policy::grant::ApprovalGrant` is a separate Ed25519 type. It is used by
protocol messages for features that this build does not have — `FsWrite`,
`FsPatch`, `FsPersistApply`, `FsPersistRevert`, and capture — and no live path
signs or verifies one. The `hub_keys` table it would need is created by migration
0001 and never written, so the approval public key that the hub sends in a
welcome is all zeros and fails closed.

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
- Key rotation with an old-key signature is Phase 10.
