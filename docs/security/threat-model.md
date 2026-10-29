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

The order is the order of the build. Rank 1 is the adversary that this design makes
routine rather than exotic: Aerie puts a model inside the loop on purpose, and the model
is untrusted by design, so the common attack is a legitimate channel using legitimate
authority. Ranks are reviewed when an invariant changes, not per release.

| Rank | Adversary | Capability | Main control |
|---|---|---|---|
| 1 | A prompt-injected model | Sends hostile tool calls | Policy runs outside the model. R2 and R3 need a human approval. |
| 1 | A hostile model provider | Returns hostile tool calls and text | Same as above, plus egress deny by default. |
| 2 | A hostile local user, or a stolen machine holding the store | Reads the data directory | File modes, encrypted secrets, no plaintext key on disk. Since 7.49.72 an agent holds no private key, so it cannot sign an approval and cannot open another machine's rows. |
| 3 | A malicious package | Runs code at install time | Signature, hash, SBOM, malware scan, and approval before install. |
| 4 | A stolen agent secret | Connects as a machine | Secret hashing, rotation, revocation, per-machine scope. |
| 4 | A stolen session token | Acts as the owner in the UI | Short session life, HttpOnly cookie, step-up for R3. |
| 4 | A forged hub message | Tries to skip the local policy | The agent repeats the policy check and verifies the signature. |
| 4 | A malicious plugin or MCP server | Calls tools with its own name | Signed manifest, declared permissions, no hub key, scoped leases. |
| 1 | A bug in Aerie | Skips a control | Fail closed, tests per invariant, red team phase. Ranked with the first group because a bug is not an outsider and the model can reach it first. |
| — | A network attacker between the hub and an agent | Reads or rewrites the fleet link | Outside the ranked set: mutual TLS with a pinned key, on an interface that should be a tailnet. A closed port is a better control than a ranked adversary. |
| — | A nation-state with an implant on the host | Everything | Outside the boundary. Use a dedicated machine, and read the residual risk below. |

## Decisions

Answers to the questions this page cannot answer from the code. Each one is a decision
with a reason, so a later change is an argument and not a preference.

| Question | Decision | Why |
|---|---|---|
| Who is the adversary? | The ranked list above, and nothing else. Rank 1 is the model, the provider, and a bug in Aerie; rank 2 is a stolen machine; rank 3 is a package; rank 4 is a stolen token, a stolen agent secret, and a hostile plugin. | The model is inside the loop by design and is untrusted by design. Ranking an outsider first would put effort into a boundary that is not the one that gets crossed. |
| May a capture exist at rest? | No, by default. A frame goes to the model and is discarded. Keeping one is an explicit act: sealed with a key derived from the machine's own identity, 24-hour expiry, and an audit row that names the capture and not its contents. | A screenshot is unbounded. You cannot redact what you did not know was in the frame, so the only safe default is that nothing is kept. |
| How many approvals before the owner stops reading? | Built: at most 6 an hour, a pause after 3 denials of the same action, and a printed suggestion of a policy rule when the same action is approved twice. `--over-budget` proceeds and records the exception. | The failure is behavioural and the owner is the last to notice it. The system detects the condition; the owner does not report it. |
| What blast radius is accepted? | One job deletes its own working directory, writes nowhere else, spends up to its per-run cost cap, and touches no other machine. A revoked agent acts until its next check-in, 30 seconds at most. | These are bounded and each one is visible in the audit log. Not accepted: network egress, reading the data directory, or starting another job. |
| What happens when a laptop is stolen? | Revocation, not recovery. The machine row is revoked from another machine and that is the whole procedure. No remote wipe is offered and none is claimed. | A wipe is a promise that cannot be verified and fails silently. Revocation is a control with a test, and the stolen host holds no private key — since 7.49.72 it cannot sign an approval. |
| Which compliance target? | None. The claim is: single-owner, self-hosted, data leaves only to the provider the owner chose. The audit export is the evidence artefact. | A framework chosen now would refuse features the owner wants and prove nothing about a system with one user. Choose one when a second person's data enters the system. |
| Which notification channel? | One signed HTTPS webhook, reusing the trigger HMAC, with a fixed payload: `event`, `severity`, `summary`, `ts`, `link`. No argv, no output, no paths. A local transport first, so the webhook has a receiver; both are built, and so are the rules over audit actions, quiet hours, and the digest that a window produces. | The payload is the control: a notification that carries a command line becomes a leak wherever the webhook points. No third-party SDK, because it would be a second outbound path that egress deny would have to allow. |
| Where does fuzzing run? | A bounded 120-second run in the local gate, with the corpus committed. Long campaigns on one machine, nightly, from the same corpus. | Two nightly runs of one corpus duplicate work. The corpus is the asset; it has to reproduce a crash on the machine that reads the report. |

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
| 3 | The model, the agent, an MCP server, and an API key cannot create an approval. | `hub_keys::tests::the_public_key_cannot_sign_a_grant_for_another_machine`: the agent holds the public half and a signature it invents is refused. Row 97 is the defect this closed. |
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

Status: reviewed 2026-10-26, after Phase 9 and the Phase 12 red-team corpus.

### Outside the boundary

- A compromised host with root access is outside the agent boundary. Use a dedicated virtual machine for the highest assurance.
- A user who approves without reading is a risk that no control removes. The UI must show the full command and the diff.
- A provider that ignores its stated data handling is outside the control of Aerie. Choose the provider with that in mind.
- An independent security review has not been performed. Everything below was found by the people who wrote the code, which is the weakest form of review there is.

### Controls that are narrower than they look

- **The injection label is a heuristic.** A message that addresses an assistant is labelled from a fixed phrase list. A message that says the same thing in words the list does not hold is not labelled. The label is a warning for a human and never a decision by the code.
- **The network declaration is a list, not a boundary.** `net.egress` is required for programs that exist to reach the network. A build tool or a script can reach it too, and what stops that is the network namespace, not the list.
- **The capability derivation covers two additions.** A credential read adds `creds.read` and a network client adds `net.egress`. A future capability that an action implies has to be added to the derivation, and nothing fails if it is forgotten.
- **A machine that verifies a grant used to hold the hub's `master.key`.** It did until 7.49.72: the approval key was derived from that file, so both ends shared it, a host with it signed a grant for any machine (row 97), and the same file opened the store. An agent now holds the public half only. The rule to keep is the shape, not the fix: a verifier must never hold a signing secret, and a secret that both ends need is a secret that either end can lose.
- **Single use needs a record, and the policy layer's record is in memory.** `GrantLedger` proves the rule, and the hub spends the approval row in the transaction that queues the job while the agent keeps an append-only file. A caller that uses none of the three has no single use.
- **A frozen job is released to a kill.** A hold keeps the process state for triage and never resumes it, because the output pipes belong to a stream task that ended at the freeze. Resuming needs a task that can be attached twice.
- **A send is recorded and, without `--submit`, nothing leaves.** The record says so on standard error. With `--submit` the record is written after the server accepts, so `sent` means the server took the message, and it says nothing about what the recipient does with it.
- **A time zone is a stored label.** The calendar stores the zone with the event and nothing converts it. Two zones that differ are shown as they were given, and an arithmetic conflict across zones is not detected.
- **The plugin transports are one request per connection.** An MCP HTTP server is reached without a session and without event streams, and a server that requires either is refused with a message saying so.
- **The MCP sandbox wrapper is applied by the caller.** `Server::spawn` starts a child with the declared roots and does not itself apply `setpriv`, the namespace, Landlock, or seccomp. The caller does, and a caller that forgets is not stopped by this type.

### Things a release must still prove

- The sandbox profiles block the red-team corpus on Windows and FreeBSD. The corpus runs on Linux and the other two platforms have never run it.
- A backup restores into a working hub, measured against a target recovery time.
- The load numbers hold at the machine count the owner expects.
- The release artefacts are reproducible from the tag.

### Why this section exists

A residual-risk list that holds only what an attacker outside the house can do is a list that flatters the build. The section above holds the controls that are narrower than their names, because those are the ones an owner will rely on without checking.
