# Threat model

Status: draft.

This document lists the assets, the adversaries, the controls, and the invariants. Every invariant has a test or a tracked test plan.

Parent: [docs/README.md](../README.md).
Design source: [13. Security architecture](../plan/implementation-plan.md#13-security-architecture), [14. Threat model highlights](../plan/implementation-plan.md#14-threat-model-highlights).

## Assets

| Asset | Why it matters |
|---|---|
| Provider API keys | A stolen key spends the owner's money and reads the owner's data. |
| Secrets in a credential store | A stolen secret opens other systems. |
| The hub signing key | A stolen key forges approvals. |
| The master key | A stolen key decrypts every stored secret. |
| Audit log | A changed log hides what happened. |
| Machine control | A hostile command destroys data or starts spyware. |
| Private files and screenshots | A leak is not reversible. |
| The owner's attention | A noisy approval prompt trains the owner to click allow. |

## Adversaries

| Adversary | Capability | Main control |
|---|---|---|
| A prompt-injected model | Sends hostile tool calls | Policy runs outside the model. R2 and R3 need a human approval. |
| A hostile model provider | Returns hostile tool calls and text | Same as above, plus egress deny by default. |
| A malicious package | Runs code at install time | Signature, hash, SBOM, malware scan, and approval before install. |
| A malicious plugin or MCP server | Calls tools with its own name | Signed manifest, declared permissions, no hub key, scoped leases. |
| A stolen session token | Acts as the owner in the UI | Short session life, HttpOnly cookie, step-up for R3. |
| A stolen agent secret | Connects as a machine | Secret hashing, rotation, revocation, per-machine scope. |
| A forged hub message | Tries to skip the local policy | The agent repeats the policy check and verifies the signature. |
| A hostile local user | Reads the data directory | File modes, encrypted secrets, no plaintext key on disk. |
| A bug in Aerie | Skips a control | Fail closed, tests per invariant, red team phase. |

## Trust boundaries

1. The browser or app and the hub. The hub authenticates every request.
2. The hub and the agent. The channel is TLS and the agent pins the hub approval key.
3. The agent and a job. The job runs in its own process group and its own network identity.
4. A job and the host. The job has no network, no credential path, and no persistence path.
5. A provider and the hub. The hub sends only what the run needs. A key never leaves the hub.

## Security invariants

The list comes from the design. The right column names the test that proves it. A row with a tracked plan is not yet implemented.

| # | Invariant | Test or plan |
|---|---|---|
| 1 | A destructive action needs a human approval bound to the exact action. | `engine::tests::allow_all_does_not_allow_a_destructive_action`, `action::tests::every_effect_field_changes_the_hash` |
| 2 | The approval is single-use, short-lived, and cannot be replayed. | `grant::tests::expired_grant_is_refused`, `grant::tests::non_single_use_grant_is_refused`. Phase 1 adds nonce consumption. |
| 3 | The model, the agent, an MCP server, and an API key cannot create an approval. | Design: only the hub holds the signing key. Test plan: Phase 4. |
| 4 | No policy mode, API key, or automation can disable approval for a destructive action. | `engine::tests::an_allow_rule_cannot_remove_the_risk_floor`, `mode::tests::destructive_classes_never_depend_on_the_mode` |
| 5 | The agent enforces policy locally. | Plan: Phase 1. The shared crate is `aerie-policy`. |
| 6 | A job cannot reach the network unless its policy allows it. | Plan: Phase 1. Phase 0 has the `NetworkPolicy` type only. |
| 7 | A job cannot read a protected path without an approval. | `paths::tests::protected_paths_match`, `classifier::tests::protected_paths_are_r3_or_denied` |
| 8 | A job cannot create persistence without an approval. | `paths::tests::persistence_paths_match`, `classifier::tests::persistence_binaries_are_r3` |
| 9 | A persistence change needs an explicit request, an R3 diff approval, a backup, and a revert path. | Plan: Phase 4. |
| 10 | A screenshot is audited. A sensitive capture is quarantined. | Plan: Phase 4. |
| 11 | A job cannot leave a process running after it exits. | Plan: Phase 1. |
| 12 | The agent cannot update itself, change its policy, or disable audit without a signed admin action. | Plan: Phase 2 and Phase 10. |
| 13 | Every failure is closed. | `decision::tests::ask_is_not_allow`, `classifier::tests::unknown_binary_is_r2`, `Envelope::from_bytes` errors are fatal |
| 14 | The full action is audited on the hub and on the agent. | `audit::tests::appends_a_linked_chain`, `audit::tests::tampering_is_detected`. Agent side in Phase 1. |

## Non-overridable actions

These actions are refused from any remote session:

- A write to a boot path or a kernel path.
- A disable of the agent, the audit log, or the policy engine.
- An export of the master key.
- A fork bomb.
- A delete of a filesystem root.
- A write to a block device.

`classifier::tests::hard_deny_is_not_overridable` and `classifier::tests::delete_of_root_is_a_hard_deny` cover the classifier part.

## Residual risk

- A compromised host with root access is outside the agent boundary. Use a dedicated virtual machine for the highest assurance.
- A user who approves without reading is a risk that no control removes. The UI must show the full command and the diff.
- A provider that ignores its stated data handling is outside the control of Aerie. Choose the provider with that in mind.
