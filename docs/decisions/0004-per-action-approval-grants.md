# 0004: Per-action approval grants

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

A prompt-injected model, a compromised provider, or a malicious MCP server can ask for a destructive action. A single "allow" switch is not enough, because it lets the next action run without a human.

## Decision

Every destructive action needs a signed, single-use grant.

- The grant is Ed25519-signed and bound to the hash of the exact action. The build shipped HMAC instead; [0012](0012-only-the-hub-holds-the-approval-key.md) records the correction and plan row 97 records the defect.
- The grant is single-use and short-lived.
- The model, the agent, an API key, and an MCP server cannot approve.
- R2 and R3 actions always need a per-action human approval, even in `allow_all`.
- The agent re-checks the grant locally before it acts.
- R3 actions need step-up authentication.
- A grant that does not match the action hash is refused and logged.

## Consequences

- The policy engine runs outside the model, in the hub and in the agent.
- Every action has a canonical hash. A change to a command, a path, or an argument invalidates the grant.
- The audit log records the request, the decision, the grant ID, and the result.
- The approval flow adds one human step to destructive work. That cost is accepted.

## Alternatives considered

- **Session-wide approval.** Rejected: one mistake then covers every later action.
- **Approval by the model.** Rejected: it removes the human from the loop.
- **Time-based blanket permission.** Rejected: it is not bound to a specific action.

## References

- [7.10 Capabilities, destructive actions, and anti-rogue controls](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls)
