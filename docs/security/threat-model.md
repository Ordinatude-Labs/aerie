# Threat model

Status: reviewed 2026-11-04, internal review 2026-11-10, updated 2026-12-22; no external review yet. The record is in [Review](#review).

This document lists the assets, the adversaries, the controls, and the invariants. Every invariant names a test or a Partial row, and every partial row names what is missing.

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
| The mobile API key and local phone data | A stolen phone or backup exposes the key, conversations, attachments, and queued prompts; a stolen key acts as the owner in the hub API. |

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
| 2 | A stolen phone, or a copied phone backup | Reads the app data directory and the Keychain, or opens an export | iOS Keychain (`kSecClassGenericPassword`, accessible when unlocked on this device only), `0600` files, and a LocalAuthentication prompt before a saved connection is used. Limits: `store.json` and Markdown exports are plaintext, builds without a Keychain bridge use `remote.key`, and biometrics has no toggle. |
| 3 | A malicious package | Runs code at install time | Signature, hash, SBOM, malware scan, and approval before install. |
| 4 | A stolen agent secret | Connects as a machine | Secret hashing, rotation, revocation, per-machine scope. |
| 4 | A stolen session token | Acts as the owner in the UI | Short session life, HttpOnly cookie; R3 step-up is not built. |
| 4 | A forged hub message | Tries to skip the local policy | The agent repeats the policy check and verifies the signature. |
| 4 | A malicious plugin or MCP server | Calls tools with its own name | Signed manifest, declared permissions, no hub key, scoped leases. |
| 4 | A stolen mobile API key, or an attacker on the mobile connection | Acts as the owner in the hub API, or reads and rewrites traffic | TLS certificate and hostname validation with the public roots or a user-pasted private-CA certificate chain (one or more PEM certificates, for that connection only) through `exchange_with_roots`; non-loopback HTTP is refused. Limitation: no certificate pinning yet. |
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

1. The browser, desktop app, or mobile client and the hub. The hub authenticates every request. The mobile client sends an `aer_` API key as a bearer token, held in the iOS Keychain or in `remote.key` (mode `0600`) on builds without a Keychain bridge. A remote address must use HTTPS; plain HTTP is allowed only on loopback. A user-pasted private-CA certificate chain (one or more PEM certificates, for that connection only) is trusted through `aerie_hub::http::exchange_with_roots`; hostname and certificate validation still apply. Certificate pinning is not built.
2. The hub and the agent. The channel is TLS and the agent pins the hub approval key.
3. The agent and a job. The job runs in its own process group and its own network identity.
4. A job and the host. The job has no network, no credential path, and no persistence path.
5. A provider and the hub. The hub sends only what the run needs. A key never leaves the hub.
6. The phone and its local data. `store.json` (mode `0600`) is plaintext and holds history, attachments, and the offline prompt queue. Markdown exports are plaintext under the app's `exports` directory, or at an absolute path inside `HOME` or the temp directory. `remote.json` holds the address and optional CA PEM at mode `0600`.

The mobile client is a remote client and cannot host a hub or perform a device action ([docs/features/mobile.md](../features/mobile.md)). Tests: `remote::tests::config_round_trips_without_the_key_in_the_json_file`, `remote::tests::plaintext_remote_and_bad_paths_are_refused`, `remote::tests::a_legacy_plaintext_key_is_migrated_out_of_remote_json`, `remote::tests::models_and_chat_work_against_a_loopback_hub`, `mobile_store::tests::conversations_persist_and_round_trip`, `mobile_store::tests::export_paths_stay_inside_the_app_directory`, `mobile_store::tests::queue_is_fifo_and_survives_reload`, `http::tests::a_private_ca_certificate_is_added_to_the_roots`, `http::tests::an_empty_or_broken_private_ca_is_refused`, and `secret::tests::fallback_key_is_private_and_deleted`. Only the iOS simulator build was run; no physical device or Android build exists ([ADR 0031](../decisions/0031-mobile-clients-are-unverified.md)).

## Security invariants

The list comes from the design. The right column names the test that proves it, or says `Partial` and names what is
missing and where it is tracked.

| # | Invariant | Test or plan |
|---|---|---|
| 1 | A destructive action needs a human approval bound to the exact action. | `engine::tests::allow_all_does_not_allow_a_destructive_action`, `action::tests::every_effect_field_changes_the_hash` |
| 2 | The approval is single-use, short-lived, and cannot be replayed. | `grant::tests::expired_grant_is_refused`, `grant::tests::non_single_use_grant_is_refused` prove the rule in the policy layer. The store is the record: `approvals::tests::a_grant_is_single_use`, `approvals::tests::queueing_consumes_the_grant_and_writes_one_job`, and the agent keeps an append-only ledger of the grants it spent. The privilege card is proved single-use under concurrency by `tools::tests::one_single_use_grant_lets_exactly_one_of_two_concurrent_calls_run`, short-lived by `privileges::tests::a_grant_expires_by_the_class_it_was_decided_under`, and connected to the queue's approval by `tools::tests::an_approved_destructive_host_command_runs_with_the_approval_the_queue_wants`. `Partial`: the agent's ledger is not named by a test in this table, and a replay across a hub restart relies on the store's `consumed_at`. |
| 3 | The model, the agent, an MCP server, and an API key cannot create an approval. | `hub_keys::tests::the_public_key_cannot_sign_a_grant_for_another_machine`: the agent holds the public half and a signature it invents is refused. Row 97 is the defect this closed. What an API key and a model can reach is narrowed and proved: `api::tests::a_remote_peer_cannot_name_a_bot_to_drive_the_tool_loop` (a key off the box cannot assume a bot), `tools::tests::a_bot_cannot_read_write_or_forget_another_bots_memory`, `tools::tests::a_bot_in_one_squad_cannot_read_or_claim_another_squads_board` (a model cannot reach another bot's state), and `tools::tests::a_standing_rule_refuses_send_message_like_any_other_gated_tool` (a rule applies to every gated tool). `Partial`: the MCP server's path into approval creation has no test here. |
| 4 | No policy mode, API key, or automation can disable approval for a destructive action. | `engine::tests::an_allow_rule_cannot_remove_the_risk_floor`, `mode::tests::destructive_classes_never_depend_on_the_mode` |
| 5 | The agent enforces policy locally. | `runner::tests::a_destructive_action_is_refused_even_in_allow_all`, `runner::tests::a_hard_deny_is_refused_with_the_reason`. The agent classifies with its own copy of the bundle before it runs anything. |
| 6 | A job cannot reach the network unless its policy allows it. | `Partial`: `egress::tests::the_default_is_isolation` proves the default mode is `Netns`; `egress::tests::the_wrapper_keeps_the_original_vector_whole` proves the wrapper keeps the vector whole or refuses; `egress::tests::an_allowlist_without_a_list_is_denied`, `egress::tests::an_empty_allowlist_is_denied`, `egress::tests::an_allowlist_needs_a_namespace`, and `egress::tests::hub_egress_is_refused_until_it_is_implemented` prove the policy branches fail closed. The Phase 1 gate checks on Linux that every job runs in a network namespace and that a machine whose probe reaches the network refuses the job. No unit test forces the failing-probe branch that the Phase 1 gate covers on Linux; `wrap_policy`'s `!probe.isolated` branch is the code path the gate covers. |
| 7 | A job cannot read a protected path without an approval. | `paths::tests::protected_paths_match`, `classifier::tests::protected_paths_are_r3_or_denied` |
| 8 | A job cannot create persistence without an approval. | `paths::tests::persistence_paths_match`, `classifier::tests::persistence_binaries_are_r3` |
| 9 | A persistence change needs an explicit request, an R3 diff approval, a backup, and a revert path. | `Partial`: the approved-change path of ADR 0018 is built (issue #4 is closed): `persist_approval::tests::a_grant_bound_to_the_live_hash_lets_the_change_stand`, `persist_approval::tests::a_grant_for_another_hash_is_refused_and_the_change_reverted`, `persist_approval::tests::a_grant_signed_by_another_key_approves_nothing`, `persist_approval::tests::a_grant_for_another_machine_approves_nothing`, and `persist_approval::tests::a_grant_that_was_already_spent_approves_nothing` prove the single-use grant bound to the path and live hash. `persist::tests::a_deleted_file_is_put_back` and `persist::tests::the_copy_and_the_baseline_are_private` cover the baseline, the private copy, and the revert; `persist::tests::an_approved_change_keeps_the_copy_it_replaced` and `persist::tests::the_kept_copy_and_the_history_are_private` cover the kept history, and `persist_approval::tests::a_rollback_grant_restores_the_previous_copy_and_audits_without_content` covers the rollback. The missing work is the hub-side diff and R3 step-up with a typed machine name (`aerie-agent persist diff` prints the changed lines on the machine), and the approval is an ordinary signed grant, not an R3 card; see [persistence-guard.md](persistence-guard.md). |
| 10 | A screenshot is audited. A sensitive capture is quarantined. | `capture::tests::a_frame_is_hashed_and_dropped_by_default`, `capture::tests::a_sensitive_frame_is_quarantined_and_purged`, `capture::tests::a_quarantined_frame_has_minutes_and_a_kept_one_has_a_day` |
| 11 | A job cannot leave a process running after it exits. | `runner::tests::a_daemon_a_job_left_is_killed_and_recorded`, `runner::tests::a_setsid_child_escapes_the_group_and_the_subreaper_finds_it` |
| 12 | The agent cannot update itself, change its policy, or disable audit without a signed admin action. | `Partial`: `pinned::tests::a_different_key_is_refused` proves the agent trusts only the hub whose key it pinned at the first welcome, and the policy and bundle writes are hub-side only. A signature-gated configuration change and an agent self-update path are Phase 2 and Phase 10 work. |
| 13 | Every failure is closed. | `decision::tests::ask_is_not_allow`, `classifier::tests::unknown_binary_is_r2`, `Envelope::from_bytes` errors are fatal |
| 14 | The full action is audited on the hub and on the agent. | `audit::tests::appends_a_linked_chain`, `audit::tests::tampering_is_detected` on the hub, and `runner::tests::a_successful_job_writes_started_and_finished_audit_rows` on the agent. |

Five invariant rows are not fully proved by a unit test: 2, 3, 9, and 12 are Partial and name their missing work, and 6 is Partial because no unit test forces the failing-probe branch that the Phase 1 gate covers on Linux.

## Non-overridable actions

These actions are refused from any remote session:

- A write to a boot path or a kernel path.
- A disable of the agent, the audit log, or the policy engine.
- An export of the master key.
- A fork bomb.
- A delete of a filesystem root.
- A write to a block device.

`engine::tests::hard_deny_is_not_overridable` proves the engine refuses a hard deny, and `classifier::tests::delete_of_root_is_a_hard_deny` proves `rm -rf /` is classified as one.

## Review

Reviewed 2026-11-04 against the tree at `af47ccf`, by the maintainer, for the owner to accept.

**What was reviewed.** This document, against the code that exists: every asset, every adversary, every decision, every
invariant, and the residual risk below.

**Method.** Each invariant was read with the test it names, the test was run, and the result recorded. A row that named a
phase instead of a test was replaced with the test that now proves it, or marked partial with the missing work named
and tracked as an issue. The decisions were read against the code that implements them, and the residual-risk list was
re-read for controls that have become narrower or wider since 2026-10-26.

**What the review found.**

- Every invariant that names a test names one that exists and passes. The tests in the table were run for this review;
  the count is 14 invariants, 5 of which are proved by more than one test. Five invariant rows are not fully proved by a
  unit test: 2, 3, 9, and 12 are Partial and name their missing work, and 6 is Partial because no unit test forces the
  failing-probe branch that the Phase 1 gate covers on Linux.
- Five invariants named a phase rather than a test, and four of them have been built since: local policy enforcement,
  job network isolation, capture audit and quarantine, and the process-tree cleanup. The table now names their tests.
- Two invariants were partial at the time of this review, and both said what was missing rather than being quietly
  downgraded. Invariant 9 waited on the approved persistence change of ADR 0018, tracked as issue #4; that path is
  now built and issue #4 is closed, and the row names its tests. It remains Partial only for the hub-side diff and
  R3 step-up. Invariant 12 waits on a signature-gated configuration change, which is Phase 2 and Phase 10 work.
- The notification decision in the decisions table said one signed webhook was the whole channel story. Quiet hours,
  the held digest, retries with backoff, and rules over audit actions are built, so the decision now says so and points
  at the channel work that is not.

**The internal review of 2026-11-10, and what it changed here.** An internal review of the
tree found invariants 2, 3, and 6 not proved by this table. The eleven fixes of plan §7.49.296 changed
two verdicts and left the third alone, and the table says which:

- **Invariant 2** moves from *proved by the policy layer only* to *partial*: `one_single_use_grant_lets_exactly_one_of_two_concurrent_calls_run` proves the privilege card is spent once under the
  eight-way `join_all` race, `a_grant_expires_by_the_class_it_was_decided_under` proves the expiry,
  and `an_approved_destructive_host_command_runs_with_the_approval_the_queue_wants` proves the card
  and the queue's approval are the same action. What remains unproved is the agent's ledger row and
  the replay-across-restart case, both named in the row.
- **Invariant 3** moves to *partial* in the same way: the old row proved only that the public half
  cannot sign. The new tests prove an API key off the box cannot name a bot, a model cannot read,
  write or forget another bot's memory or board, and a standing rule reaches every gated tool. The
  MCP server's path has no test here.
- **The 2026-11-10 internal review added no egress test, and invariant 6 remains Partial.** The row
  keeps the Phase 1 gate claim as evidence on Linux; no unit test forces the failing-probe branch that the
  gate covers, and the review's reading is not answered by any of these eleven fixes.

The same internal review accepted three weaknesses rather than fixing them; the three are tagged `Accepted risk (2026-11-10 internal review)` under [residual risk](#controls-that-are-narrower-than-they-look).

**What this review is not.** It is not independent. It was performed by the people who wrote the code, which the
residual-risk section already names as the weakest form of review there is, and the independent review is tracked as
issue #17.

**Accepted by.** Ryan Marrs, the owner, on 2026-11-04. This is the acceptance the Phase 0 gate item waited for.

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
- **Accepted risk (2026-11-10 internal review): the audit chain is unkeyed, so it is tamper-evident and not tamper-proof.** `verify_chain` catches an edit to a row. A holder of the data directory can drop the update and delete triggers and recompute the whole chain, and the test that proves the chain proves it by doing exactly that. The adversary this holds against is a *reader* of the machine, which is what the asset table names; a writer who recomputes is outside it, and the table should be read that way.
- **Accepted risk (2026-11-10 internal review): `is_private_address` does not recognise an IPv4-mapped IPv6 address.** `::ffff:127.0.0.1` and `::ffff:169.254.169.254` answer false, so a connector whose host is written in that form is not blocked by `allow_private = false` and not caught by `refuse_private_resolution`. Reaching it needs the owner to write that literal as the connector's host, so it is a configuration hazard rather than a live hole. The fix is to unmap before classifying.
- **Accepted risk (2026-11-10 internal review): `Credential::Lease` resolves a lease without checking whose it is.** `credential()` honours any granted, unexpired lease id named in a connector's credential column and never compares the lease's bot with the caller's. The id is set by the owner in the connector, so a bot cannot reach another's lease by naming it in a tool argument — it is a misconfiguration hazard, and the check that would make it structural is not built.
- **Added 2026-12-22 for the mobile remote client; not one of the three accepted by the 2026-11-10 internal review: the mobile client holds a bearer API key and a plaintext local store.** The iOS Keychain holds the key when unlocked on this device only; `remote.json` and `store.json` are mode `0600` and hold the address, CA PEM, history, attachments, and the offline queue in plaintext, and a Markdown export is plaintext. Builds without a Keychain bridge use `remote.key` at mode `0600`. Certificate pinning is not built, and the LocalAuthentication prompt before a saved connection has no toggle and has not run on a physical device.

- **The MCP sandbox wrapper is applied by the caller.** `Server::spawn` starts a child with the declared roots and does not itself apply `setpriv`, the namespace, Landlock, or seccomp. The caller does, and a caller that forgets is not stopped by this type.

### Things a release must still prove

- The sandbox profiles block the red-team corpus on Windows. The corpus runs on Linux, and Windows has never run it. FreeBSD is not a supported platform ([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)).
- A backup restores into a working hub, measured against a target recovery time.
- The load numbers hold at the machine count the owner expects.
- The release artefacts are reproducible from the tag.

### Why this section exists

A residual-risk list that holds only what an attacker outside the house can do is a list that flatters the build. The section above holds the controls that are narrower than their names, because those are the ones an owner will rely on without checking.
