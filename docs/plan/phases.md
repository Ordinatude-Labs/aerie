# Phase plan

Status: draft, with the state of each phase as the build finds it.

Each phase has a goal, work packages, deliverables, tests, a security gate, and an acceptance check. The order is a dependency chain, not a calendar. A phase starts only when its dependencies pass their security gates.

Phases 8, 9, and 10 share prerequisites and can run in parallel. Phase 7 (squads) and Phase 11 (mobile) are optional tracks. Phase 13 is Version 2 and is not part of release 1.0.

Parent: [docs/README.md](../README.md).

## Summary

| Phase | Name | Goal | Depends on |
|---|---|---|---|
| 0 | Foundation and security baseline | create a buildable, testable workspace with the security model written down and enforced by tests. | none |
| 1 | Hub and agent core with hardened execution baseline | enroll machines and run commands with a fail-closed policy, no hidden capabilities, and no job network. | Phase 0 |
| 2 | Guided installer, Tailscale onboarding, and hardened mode | install the hub and agent with secure defaults, verified software, and a working doctor. | Phase 1 |
| 3 | Setup, chat, and sandboxed terminal | configure any OpenAI-compatible provider and use the planner, with no unsafe terminal. | Phase 2 |
| 4 | Files, policy, approvals, audit, and software verification | enforce explicit permission for destructive actions and prevent exfiltration, spyware, and unverified installs. | Phase 3 |
| 5 | OpenAI-compatible API | expose the fleet as an OpenAI-compatible provider without weakening security. | Phase 3 and Phase 4. |
| 6 | Multi-machine coordination | coordinate work across machines without granting any worker more power than the user. | Phase 4 |
| 7 | Bot squads, routines, shared workspace, and integrations (optional track) | make it possible to replicate a multi-bot work week, without making it the default. | Phase 5 and Phase 6. Optional for 1.0. |
| 8 | Assistant actions: email, calendar, scheduling, reservations | handle everyday assistant work with draft-first flows and hard confirmations for anything that touches other people, money, or a commitment. | Phase 4 and Phase 6. |
| 9 | Quality gate, unknown-failure lane, and learning loop | prove that work is correct, handle surprises without a silent path, and turn recurring mistakes into tested checks. | Phase 4 and Phase 6. Can run in parallel with Phase 8 and Phase 10. Must complete before Phase 12. |
| 10 | MCP, desktop app, packaging, and signed releases | add integrations and distribution without adding unverified code or new attack surface. | Phase 5 and Phase 6. |
| 11 | Mobile apps (optional track) | a chat-only Android and iOS client with device assistance, using the same encrypted transport and policy. | Phase 10 |
| 12 | Hardening, red team, and release | prove the controls, document the residual risk, and ship a hardened release. | Phase 10 and Phase 9. When the optional Phase 7 or Phase 11 tracks are enabled, they must also be complete. |
| 13 | Teams and cross-user collaboration (Version 2, after 1.0) | let an owner invite other people to a shared project without ever sharing a credential or spending another person's tokens without consent. | Phase 12. Optional. Not part of initial setup. The first slice is built: migration `0062` adds `teams`, `team_members`, `roles` (seeded as rows), and `role_bindings`, plus `team_id` and `visibility` on `projects` and `conversations`; `crates/store/src/teams.rs` grants nothing without a binding, bounds a grant by scope, expiry, and member status, keeps at least one team owner, and is the one place that decides who reads a conversation (plan §7.49.114). Invitations are built: a single-use token stored as a SHA-256 and printed once, with a role, a scope, an optional account, and a lifetime between an hour and a fortnight; accepting writes the member and the binding together, and `aerie-hub team create|list|invite|accept|invitations|revoke` is the surface (plan §7.49.115). Review processes are partly built: a project's process is data (steps, a quorum, required roles, a holdout flag), an assignment is one member, one job, and one role, and the hub computes the status from signed evidence hashes, refusing a reviewer who is the job's author, an assignment to a member with no binding, an approval with no evidence, and — when the process requires a holdout — evidence whose bundle names no holdout run (plan §7.49.125, §7.49.128). Automatic assignment is round-robin or least-loaded (plan §7.49.126). Providers are a table: a row per account with a sealed credential, a transport-safe address, and a model list, plus `aerie-hub provider add|list|disable` (plan §7.49.129). Grants are built as a decision: a grant names one provider, models, purposes, hard caps, and an expiry, `permits` refuses an ungranted model, an ungranted purpose, or a spent cap with a distinct sentence, and `charge` checks and writes in one transaction (plan §7.49.130). The call path now asks: `provider::Context` carries a gate, `call_with_usage` checks the grant before the broker admits the call and charges it after the reply, `embed` checks it too, and the gate exists only when the configured provider row belongs to another account (plan §7.49.131). A price is a row per provider and model in integer millionths of a dollar, and the call path computes the cost before the audit row and charges it to the grant, with `priced` recorded beside it so an unpriced model is not mistaken for a free one (plan §7.49.133). A process can require family separation and `assign` refuses a reviewer on the worker's model family, failing closed when either model is unrecorded (plan §7.49.134). A review past its due time is escalated to the next required role and then the project owner, once per level, with the notification in the audit chain (plan §7.49.138). The sweep runs in the serving hub every minute and the command calls the same function (plan §7.49.139). The holdout runs: four planted defects go through the gate and a run passes only when every one is refused, recorded in `holdout_runs` and exiting non-zero on a miss (plan §7.49.140). An approval under a holdout process cites a run that must exist, have passed, and have checked that project (plan §7.49.141). Federation has its trust layer: a peer is a public key with a fingerprint, a signed message is verified in the cheap order and refused as a replay by its nonce (plan §7.49.142). `POST /federation/message` accepts a signed envelope and dispatches on its kind, with `ping` as the only kind (plan §7.49.144). The envelope names the sender by the SHA-256 of its key, not by the receiver's row identifier, because an identifier only the receiver holds is an address no peer can write (plan §7.49.146). Bodies beyond a ping: `status` answers counts and no machine identifier, and `job.run` delegates R0 and R1 work, classifying with the peer's own bundle and refusing anything that needs an approval only this installation can issue (plan §7.49.145). The sending half is built: a federated message is signed with a second key of its own role, `peer identity` prints the value the other installation pairs, `peer ping|status|run` send, and an answered delegation is a `peer_jobs` row holding the origin identifier, the peer's job identifier or its refusal, and the exact signed body, with the endpoint re-checked on the way out (plan §7.49.147). A delegated job is answered: the runner keeps who asked, in a row whose peer is nullable because pairing is an exchange, and sends `job.result` when the job ends from a task of its own; the asking side stores the peer's own status, exit code, signal, and up to 16 KiB of output once per request, and `peer results` prints them (plan §7.49.149). An answer that could not be delivered is not lost: `delegated_jobs.answered_at` is written only after the peer answers, `peer resend` rebuilds the pending answers from the job's own row and prints what it managed, and `peer outbound` says `awaiting` or `answered` (plan §7.49.150). Not built: a deadline for an answer that never comes, a reviewer-model holdout, deriving the reviewer's model from a credential binding, a `cross_user_calls` ledger separate from the grant usage, escalation, the holdout runner, and federation |

## Detail

The full work packages, deliverables, security gates, and acceptance checks are in the design source:

- [12. Detailed phase plan](implementation-plan.md#12-detailed-phase-plan)

## Audit follow-up

The 2026-10-25 external audit changed nine areas of the plan. Each item below is
tracked with its phase, because a control that is written down but unscheduled is
not a control.

| Item | Phase | Why it cannot wait for a later release |
|---|---|---|
| Exclusive file locks in the agent | 1 | The write path is built in Phase 1. A lock added later must audit every call site. |
| Serialized provider request broker | 1 | Fan-out begins in Phase 1, so the stampede becomes possible there. |
| Hybrid job output storage | 1 | The schema is created in Phase 1. Changing storage later means a migration and a backfill. |
| Container network isolation | 2 | The container feature ships in Phase 2. |
| Certificate renewal past expiry | 2 | Phase 2 issues certificates, so the recovery path must exist when the first one can expire. |
| Mask before OCR | 2 | Capture ships in Phase 2. |
| Single-family gate mode | 9 | The gate ships in Phase 9, and it is unusable for a solo owner without this. |
| Process freeze on an incident | 9 | The unknown-failure lane ships in Phase 9. |
| Separate transfer channels | 6 | Multi-machine transfer ships in Phase 6. |

## Phase 0 status

Status: draft. Last update 2026-10-25.

| Work package | State | Evidence |
|---|---|---|
| Repository, license, `.gitignore`, `SECURITY.md`, `CONTRIBUTING.md` | done | commit `22be21b` |
| Documentation skeleton from plan §6 | done | `docs/` |
| Cargo workspace and crate skeletons | done | `Cargo.toml`, `crates/` |
| Owner account and one default workspace | done | `crates/store/src/bootstrap.rs` |
| Policy and prompt bundle versioning | done | `bundles/`, `crates/store/src/bundles.rs` |
| Eval harness skeleton in CI | done | `crates/eval`, `aerie-eval --cases crates/eval/cases/basic.json` in `scripts/check.sh` |
| Security docs | done | `docs/security/` |
| Capability matrix and R0 to R3 | done | `crates/policy/src/capability.rs`, `risk.rs` |
| Protocol v1 | done | `crates/protocol` |
| Policy schema and classifier | done | `crates/policy` |
| Secret handling and redaction | done | `crates/core/src/secret.rs`, `redact.rs` |
| SQLite migrations, audit chain, sealed store | done | `crates/store/migrations`, `audit.rs`, `secret_store.rs` |
| Envelope encryption with per-class data keys | done | `crates/store/src/keys.rs`, migration `0002` |
| Unlock methods: file, env, passkey, recovery | done | `crates/store/src/master_key.rs`, `passkey.rs`, `recovery.rs` |
| TPM unlock | done | `crates/store/src/tpm.rs`, built and tested in `devcontainer/tpm` against a software TPM |
| TPM PCR policy | done | PCR 7 policy; `scripts/tpm-dev.sh pcr-check` proves a changed PCR refuses the unseal |
| OS credential store unlock | done | `crates/store/src/keystore.rs`, feature `keystore`, kernel keyring or Secret Service, Keychain, Credential Manager |
| Offline recovery key | done | printed once at `store init`, `key recover` restores the same key |
| Test fixtures | done | mock agent, approval fixtures, a local provider server the client is proven against, the test PKI scripts, and `crates/policy/tests/malicious.rs` with 17 samples |
| Supply-chain baseline | done | lockfiles, `deny.toml`, `audit.toml`, and `scripts/sbom.py` writing CycloneDX 1.5 from `Cargo.lock`; the SBOM is now a release artefact, written before the checksums so the signature covers it, in both `scripts/release.sh` and `.github/workflows/release.yml` |

### Phase 0 gate

| Gate item | State |
|---|---|
| The workspace builds on Linux | pass |
| Protocol and policy crates have unit tests | pass, 72 policy tests and 12 protocol tests |
| Fuzz targets exist | pass, `fuzz/`. CI runs them later. |
| Every invariant has a test or a tracked plan | pass, see the threat model table |
| No plaintext secret in the repository | pass |
| The default policy denies an unknown action | pass |
| The protocol rejects an unknown field and an oversized message | pass |
| The threat model review | pending, needs the owner |

## Phase 1 status

Status: complete, with three items carried into Phase 2 by dependency. Last update 2026-10-26.

Branch scans run on demand only and pull-request scans run automatically.
`scripts/check.sh` is the authoritative gate on this machine until the release
phase; see [CONTRIBUTING.md](../../CONTRIBUTING.md#continuous-integration).

The running record of what the build proved is plan
[7.49](../plan/implementation-plan.md#749-findings-from-the-phase-1-build).

| Work package | State | Evidence |
|---|---|---|
| Enrolment with a one-time token and a 32-byte secret | done | `crates/store/src/enrolment.rs`, `machine token` |
| Secret hashing, rotation, and revocation | done | `machine rotate`, `machine revoke`, `enrolment::revoke_machine` |
| Audit row for every machine change | done | `machine.token_issued`, `machine.revoked`, `machine.secret_rotated` |
| Typed job execution with a process group and a timeout | done | `crates/agent/src/runner.rs` |
| Environment sanitization | done | The runner clears the environment and keeps `PATH` and `HOME` only |
| Local policy enforcement, fail closed | done | `runner::authorise` |
| Approval stub that denies R2 and R3 | done | The refusal is an error and no job row is written |
| Allowed file roots and a working directory guard | done | `crates/agent/src/guard.rs`: canonical roots, component match, symlink and `..` refusal, empty list fails closed |
| Exclusive file locks and the atomic write | done | `crates/agent/src/fsops.rs` |
| Hybrid job output storage | done | `crates/store/src/jobs.rs`, migration `0004` |
| Local audit log for every job | done | `job.started`, `job.finished`, and `job.refused` from `runner.rs`; the start row fails the job when it cannot be written |
| Binary integrity hash | done | `crates/agent/src/integrity.rs`, heartbeat carries the hash, the hub quarantines a mismatch |
| Outbound connection with machine authentication | done | `crates/hub/src/transport.rs`, `crates/agent/src/transport.rs` |
| Heartbeat and reconnect with backoff and jitter | done | `transport::session`, `connect_forever` |
| TLS on the agent connection | done | The agent speaks TLS to a `wss://` hub with the public roots, or with only the hub's private CA when `hub_ca` is set; the two never mix |
| One session per machine and a replay window | done | `crates/hub/src/session.rs` |
| A failed enrolment is reclaimed, not orphaned | done | `enrolment::reclaim`, ADR 0011 |
| A job crosses the session with output and exit code | done | `transport::integration::a_queued_job_is_dispatched_to_the_agent` |
| `aerie-hub run --machine <id> -- uname -a` | done | Manual run, output in about a second |
| Cancellation over the session | done | `aerie-hub cancel`, `RunningJobs`, `runner::wait_for_cancel` |
| A machine starts `pending` and becomes `active` on first use | done | `enrolment::tests::a_new_machine_is_pending_until_it_connects` |
| Pruning an abandoned enrolment | done | `machine prune` |
| PTY, disabled by default | done | The gate, the audit, raw mode on the local terminal, and a signed grant that travels in the open request: the agent verifies it with the hub key, refuses another machine's grant, an expired one, a replayed one, and a bad signature |
| Orphan detection across the process tree | done | `runner.rs` scans the group through `/proc`, kills survivors, and writes `job.orphans_killed`; a Linux test covers it |
| Egress baseline: network namespace with loopback only | done | `crates/agent/src/egress.rs`, probe re-execs the agent |
| nftables rules inside the namespace and an allowlist | done | `network_allowlist` in the agent config supplies addresses and ports; the runner applies a drop-by-default ruleset before the job, and an empty list still refuses |
| Serialized provider request broker with a token bucket | done | `crates/hub/src/broker.rs`, 7 tests. The Phase 3 client is the caller. |
| Output gap detection | done | migration 0007, `jobs::missing_seqs`, `transport::integration::a_lost_chunk_fails_the_job_without_dropping_the_session` |
| An admin channel, so the command line does not open the store | done | `crates/hub/src/admin.rs`, `admin.sock` at `0600` |
| Two fake agents against one listener, with a restart | done | `transport::integration::two_machines_run_their_own_jobs_and_the_queue_survives_a_restart` |
| A real hub and a real agent, with an approval | done | `scripts/smoke.sh`, run by the gate: enrolment over the wire, the machine becoming active, a read-only job whose output is read back, a write refused without an approval, the same write running once with one, the same approval refused for a second job, a file written and read back byte-identical, a task added, dispatched and collected `done`, a cron schedule whose preview prints three runs in its zone and which fires to `done`, a windowed schedule whose eight previewed runs are all inside the hours and on weekdays and whose backwards window is refused, two schedules that fire on their own — one running to `done` and one refused for the approval it needs — a container job that runs in the image, a second image refused for the allowlist, a container proved to have no interface but the loopback, and a scheduled container job that fires and ends `done` with no client — a job cancelled while it waits in the queue for a stopped agent and proved never to run, a quarantine that refuses work and a release that restores it, and a fleet hold released with a step-up approval, an R0 terminal that opens with no approval, an R2 terminal refused without one and opened with one, a running job cancelled and collected as `cancelled`, the agent kill switch stopping a running job and refusing a new one with its reason reaching the operator, the resume restoring work, a 600 KiB file crossing unchanged and a file above the cap refused with the number, a revoked machine stopping the job it was running and refusing a new job, a file request and a reconnect, and an audit export that verifies, with an edited body refused for its hash. Each refusal is checked for the reason it names, so a job that fails for another cause does not pass the step. It found rows 77 to 96, which no unit test could |

### Phase 4 status

Status: partial. Last update 2026-11-02. Every row in the table below is `done`
except one with the state `pending` and three `partial`, which the plan's Phase 4
section lists and this build has in the state named. They are rows now instead of
an assumption, and none of them has been deferred by a decision.

| Work package | State | Evidence |
|---|---|---|
| Approval budget and denial record | done | `approvals::BUDGET_PER_HOUR` (6), `issued_since`, `approved_since`, `denied_since`, `record_denial`; `aerie-hub approve --budget <n> --over-budget` and `aerie-hub deny --machine -- <argv>`. The seventh approval in an hour is refused with the count, three denials of one action stop the question, a second approval of one action prints a suggestion to write a policy rule, and an override writes `approval.over_budget`. The `approval.issued` row moved into `approvals::issue`, so every caller is counted (row 102). 5 CLI tests, 1 store test, and 4 smoke steps |
| Signed single-use approval grants | done | migration 0011, `crates/store/src/approvals.rs`; the scheme moved to Ed25519 in the row below (row 97 was the shared key) |
| Ed25519 approval grants, with the private key only in the hub | done | [7.49.72](implementation-plan.md#74972-the-key-every-machine-held): `crates/store/src/hub_keys.rs` seals the private half and retires a key without deleting it; migration 0047 adds `nonce` and `key_id`; the welcome carries the public half and its identifier; `crates/agent/src/pinned.rs` pins it and refuses a different one; `verify_grant` checks the key, the machine, the action hash, and the expiry; `aerie-agent check` reports the pinned key; the agent no longer loads `master.key`. Protocol 2.0. 10 new tests, and `scripts/smoke.sh` proves the agent holds no master key while an approval still runs. Rows 97, 98, and 99 |
| Step-up approval for a fleet resume | done | `fleet release --approval <id>` |
| File read and write over the session | done | `FileRead`, `FileWrite`, `FileResult`, `guard::check_path` first, 1 MiB read cap, locked atomic write, one audit row per operation |
| Policy classification | done | `crates/policy`, R0 to R3, hard deny |
| Software verification of an install | done | migration 0013, `crates/store/src/artefacts.rs`, `aerie-hub artefact verify`; an R3 installer job names a file with a verified hash and signature, the hash is rechecked at queue time and again in the agent before it executes |
| Audit coverage of every sensitive action | done | Jobs, files, terminals, machines, capabilities, approvals, the fleet, backups, chat turns, planner steps, API requests and refusals, and provider calls are recorded, each with an identifier, a length, or a duration and never with a secret, a prompt, or a reply |
| Capture: screenshots, audio, video, clipboard, input events | partial | screenshots are built: `crates/agent/src/capture.rs` reads the root window over the X protocol with `x11rb` and encodes a PNG, `aerie-agent capture` keeps nothing unless `--keep`, and a kept frame is sealed with AES-256-GCM under an HKDF key derived from the machine's identity secret (row 105), pruned after 24 hours, and opened only by `capture --show`, which audits `capture.exported`. `scripts/capture-check.sh` runs the X11 test and a real sealed round trip under Xvfb. A window can be read by identifier or by `active`, and a frame marked `--sensitive` is quarantined for fifteen minutes and removable with `capture --purge`. Wayland goes through the desktop portal over D-Bus (`crates/agent/src/portal.rs`), chosen by the session rather than by `DISPLAY` (row 106), with the portal's file read and deleted; `scripts/portal-check.sh` proves the call against a fake portal on a private bus, and a real compositor is untouched. The clipboard is built: `aerie-agent clipboard [--set]` reads the `CLIPBOARD` selection as `UTF8_STRING` with a deadline and a cap, or owns it for `--seconds`, off unless `clients.clipboard` is set, audited with size and hash and never the text, and a text that looks like a secret is refused without `--allow-sensitive`. Input injection is built over XTEST: `input --text|--key|--click`, off unless `clients.input` is set, one audit row with a summary and never the characters, and no observation path at all. `scripts/capture-check.sh` runs both under Xvfb, including a real clipboard round trip and an injected key that a focused window of the test receives. Audio is built: `aerie-agent audio --seconds N` records up to ten minutes through `parec` or `pw-record`, wraps the PCM in a 16 kHz mono WAV, seals a kept recording for seven days in `<data-dir>/media` (row 105's key), and audits the duration, size, and hash; off unless `clients.audio` is set, with `audio --show` to open one. `scripts/audio-check.sh` records a real second from this machine's sound server, and the gate runs it. Video is built: `aerie-agent video --seconds N --fps F` records up to ten minutes at up to fifteen frames a second as one AVI with an MJPEG stream (`jpeg-encoder` for the frames and a hand-written container), sealed for seven days when `--keep` is given, audited with duration, rate, frame count, size, and hash; off unless `clients.video` is set. `scripts/video-check.sh` records four frames under Xvfb and has `ffprobe` and `ffmpeg` open and decode the file, and the gate runs it. Not built: the visible indicator and the consent confirmation. The owner decided on 2026-11-02 that a running capture shows a banner in the interface and a line on the terminal; the remaining work is the banner and a recorded consent, not a decision |
| Persistence watcher and auto-revert | partial | the baseline, the private copies, the revert, and the audit row are built: `crates/agent/src/persist.rs`, `persist.paths` in the agent config, `aerie-agent persist baseline\|check\|status`, and a check after every job. It is `partial` and not `done` because there is no watch: the check is a poll, so a change between jobs is reverted at the next job or the next command. The approved-change path is decided in [ADR 0018](../decisions/0018-persistence-approval-by-hash.md): a single-use approval bound to the live file hash, issued by `aerie-hub persist approve <machine> <path>` and consumed by the agent, which then writes a new baseline. It is not built. [persistence-guard.md](../security/persistence-guard.md) states both limits |
| Secret providers and the injector | partial | the injector half is built: `crates/hub/src/inject.rs` and `aerie-hub inject --provider --allow --secret-stdin -- <program>`, with a test that the value is readable on the inherited descriptor and absent from `/proc/self/environ` and `/proc/self/cmdline`. The provider half is now started: migration `0064` adds `secret_providers` and `secret_provider_health`, `crates/store/src/secrets.rs` holds the record, the `secret://<provider>/<path>` parser, the allowlist rule, the health history, and the audit of every change, and `crates/hub/src/secrets.rs` is the one resolver with the age, `local_file`, and Vault/OpenBao KV v2 backends, the per-provider and per-path minute budget, and `secret.resolved`/`secret.refused` rows that never hold a value. A Vault reference names the field (`<mount>/<path>#<field>`) because KV v2 returns an object; the token travels in `X-Vault-Token`, and the transport is TLS for a remote host and plaintext for loopback only (`crates/hub/src/http.rs`). `aerie-hub secret add\|list\|enable\|disable\|check\|resolve` is the surface; `resolve` prints the size and never the value. 14 store tests, 8 resolver tests, 6 Vault tests, and a real run that added a local provider, resolved 7 bytes, refused a path outside the allowlist, checked it, disabled it, and proved the export holds no plaintext; a second run against a fake Vault on loopback resolved a KV v2 field and reported health `ok`. Not built: the Bitwarden, 1Password, and cloud backends (each refuses by name), the `request_secret` tool and the protocol path from an agent, and the setup form ([ADR 0016](../decisions/0016-secret-provider-interface.md), plan §7.49.118, §7.49.120) |
| Admin read API | done | `crates/hub/src/admin_api.rs` and `GET /admin/{status,machines,jobs,audit}` on the API listener, authenticated by an API key with the admin role (`apikey new --admin`, migration 0046). Read only: a write is `405`, a chat key is `403`, and no route returns a job's argv. `docs/operations/admin-api.md`. 1 test, and the round trip is proved by hand against a real listener |
| Security centre UI | done | [SecurityView.vue](../../ui/src/views/SecurityView.vue) draws the six things Phase 4 lists: an alerts card derived by `ui/src/security/alerts.ts` from the four admin reads (the fleet hold, a quarantined machine, a held machine, an active machine with no integrity baseline, a refused job, and the running count) in severity order, a global pause that names the reason and points at `aerie-hub fleet release`, a machines table with the hold and the recorded integrity hash per machine, a process monitor listing running jobs, an egress monitor grouped by `network_policy`, and the integrity column itself. The two facts that were not on the route are now reads: `/admin/machines` carries `held` and `integrity`, and `/admin/jobs` carries `network_policy`. No write route was added, because a stop stays on the command line: 9 alert tests, 2 new view tests, 2 new hub route tests, and 111 UI tests in the gate. Plan §7.49.116 |
| Notification channels and rules | pending | not built: no notifier, quiet hours, digest, or channel transport exists. [ADR 0017](../decisions/0017-notification-transports.md) answers the two things that were blocking it: 1.0 carries in-app, desktop, push, email, Slack, Teams, and webhook, with push carried as a channel and a device-token store until Phase 11 provides a device; and every network destination is a per-rule URL on the rule's allowlist with a fixed payload (event, machine, job or approval id, time, one reason line) that never carries an argv, output, prompt, reply, or secret. Slack and Teams are presets over the webhook transport |
| Policy what-if replay | done | `aerie-hub policy what-if --limit N [--policy file.json] [--machine id] [--json]`, `crates/hub/src/whatif.rs`: replays the recorded argument vectors through the decision pipeline twice, once with the bundle in force and once with the proposed one, reports only the verdicts that differ, honours each machine's own capability set, writes one `policy.whatif` audit row with counts and a bundle hash and no command, and touches no job, approval, or policy row. 6 tests, including one that compares every job row before and after |
| Immutable audit export with a signed manifest | done | `aerie-hub audit export --out <path> [--after <id>] [--limit N]` writes one JSON object per row and `<path>.manifest.json` with the range, count, head hash, body SHA-256, and an HMAC-SHA256 under an HKDF key from `master.key`. `aerie-hub audit verify-export --body --manifest` checks the signature, the body hash, the range, the head, and every link. Runbook: [audit-export.md](../operations/audit-export.md). 10 tests |

## Phase 6 status

Status: complete. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| Task graph in the store | done | migration 0014, `crates/store/src/tasks.rs`: create, claim, start, finish, get, list, children, and a recursive `cascade_cancel` that leaves terminal tasks alone |
| A task is claimed once, by an active machine | done | one `UPDATE` with `rows_affected` as success; a quarantined or pending machine is refused with the state in the message |
| `task add`, `list`, `show`, `cancel` | done | audited with the task id and the parent, never the payload. `task add` carries `--machine`, `--cwd`, and the command in the payload that `dispatch` reads |
| Dispatch a task to a machine as a job | done | `task dispatch <id>` and `task collect <id>` over the admin socket; the job goes through the same path as any other, so policy, approvals, the artefact gate, and the fleet hold apply unchanged. The working directory comes from the payload, because a relative one is refused by the agent |
| Lead and worker protocol | done | `task release <parent>` over the admin socket releases the pending children of a `done` parent, refuses a parent that is not finished with its state named, and releases nothing when the parent failed, with a line on standard error so a pipe cannot mistake silence for success |
| A test with two machines passing a task between them | done | `transport::integration::two_machines_run_their_own_tasks`: the parent runs on A and ends `done`, the child runs on B and ends `failed`, and neither machine sees the other's job |

## Phase 9 status

Status: complete for the 1.0 scope, with two items carried and one partial row.
Last update 2026-10-28.

The two carried items are blocked on something other than effort and both are
named in the table below: the expected evidence hash still arrives from the owner
instead of from a commit status, which is the CI integration in Phase 10, and a
frozen job releases to a kill instead of resuming, which needs a stream task that
can be attached twice.

| Work package | State | Evidence |
|---|---|---|
| Eval harness for prompt and policy decisions | done | `crates/eval`, binary `aerie-eval`; a case holds a goal, a canned reply, and an expected outcome, and the harness runs the reply through the real parser and the real gate |
| The harness runs the same code as the hub | done | `crates/protocol/src/proposal.rs` holds `Proposal`, `parse`, and `gate`; the hub re-exports them and the harness imports them |
| A suite that can fail | done | `crates/eval/tests/run.rs` asserts a wrong expectation prints `FAIL` and does not panic; the shipped set holds two allowed, two refused, and one malformed reply |
| The harness is part of the gate | done | `scripts/check.sh` runs `aerie-eval --cases crates/eval/cases/basic.json` |
| Owner-signed acceptance criteria | done | migration 0015, `crates/store/src/criteria.rs`; a criterion states the positive case and the negative case, `criteria_hash` is a canonical SHA-256 over the id-ordered set, `sign_criteria` signs it with a key derived under its own label, and `verify_criteria` fails closed on a bad signature |
| A stale criterion set is visible | done | `aerie-hub criteria show` prints the signed hash and the current hash and reports `criteria_stale` on standard error when they differ; an edit to any statement, case, or the id set changes the hash |
| Gap proposals from a bot | done | migration 0021, `crates/store/src/criteria_gap.rs`; a proposal holds the proposed id, the statement, both cases, the reason, and the reporter, and a bot can only propose |
| A proposal is decided once | done | accept copies the proposal verbatim into the criteria set in one transaction and prints that the signed set is now stale; reject writes no criterion; a second decision is refused with the state named, and the row cannot be deleted |
| State machines as data, with guards over collected facts | done | migration 0016, `crates/store/src/workflow.rs`; a definition names its initial state, the states, the events each state accepts, and `decisions.default`; the loader refuses an empty set, an unknown initial state, an unknown target, an unknown guard, a state with no transitions, and a missing default |
| A closed guard registry over collected facts | done | four named guards over `Facts` (`redChecksFailOnHeadAndSignedByAuthor`, `ciRunExistsForHead`, `evidenceHashPresent`, and a dwell breach); an unknown guard name is a load error, and `Facts` holds no free text |
| A retry cannot apply a transition twice | done | the journal is keyed by `(workflow_id, transition_number)` and rejects UPDATE and DELETE; a repeat returns the recorded outcome and writes nothing |
| No silent path | done | an event the current state does not accept goes to `decisions.default` and records the configured reason; a guard that returns false leaves the state unchanged and names the guard |
| `workflow check`, `create`, `advance`, `events` | done | `aerie-hub workflow`, audited with the workflow id, the transition number, and the event, never a fact value |
| Task status written only by the hub | done | every transition writes a `task.state` row with the identifier, the new state, and who asked, and a creation writes the `pending` baseline, so every task has an audited starting point |
| A reconciler that reverts an out-of-band change | done | `crates/store/src/tasks.rs::reconcile` verifies the audit chain, compares each stored state with the last audited one, and reverts a state that no transition explains, with a `task.state` row naming `reconciler`; a state that is explained is left alone even without a row, and a task with no row at all is reported and not changed. `aerie-hub task reconcile` prints each revert |
| Evidence bundle with a manifest hash | done | migration 0017, `crates/store/src/evidence.rs`; the hub computes the canonical hash, compares it with the declared manifest hash and with the hash the caller supplies, and compares `criteria_hash` with a signed set |
| A quarantined bundle cannot be used | done | a quarantine stores a reason and no metric, and `facts` returns `None` for it, so a guard cannot read one number from a bundle that failed a check |
| `evidence receive`, `show`, `list` | done | `aerie-hub evidence`, audited with the bundle id, the commit, and the status, never a metric value; a quarantine exits 0 because it is a recorded state |
| Fetch the expected hash from the commit status instead of the prompt | carried to Phase 10 | the v1 path takes the hash from the owner, which is safe against a bot because a bot cannot run the hub command, and weak against the owner's own mistake. Closing it needs a token, a repository configuration, and an egress path from the hub to the Git host, which is the integrations work. A bespoke HTTPS client on the hub would add an egress path without removing the need for the token, so it is not the fix |
| Unknown-failure lane: a closed reason set | done | migration 0018, `crates/store/src/unclassified.rs`; a reason outside the eight that the schema lists cannot be stored, and a stored value the code does not know is an integrity error |
| Lane stages move forward only | done | `frozen`, `snapshotted`, `triaged`, `promoted`; each step refuses the wrong current stage and names it, and a trigger rejects DELETE |
| A case holds the machine that runs it | done | entry calls `fleet::hold_machine` for the named machine and sets no global hold, so unrelated work continues; a test asserts the global hold stays clear |
| A case stops the work that is already running | done | entry asks the machine's running jobs to stop with the `unclassified` reason, so the agent freezes before it kills; two tests cover a case with a machine and a case without one |
| A new failure type is data | done | `failure_catalog` holds the code, the postmortem, the recovery path, and the detector; `promote` writes it in the same transaction as the stage |
| `unclassified enter`, `show`, `list`, `snapshot`, `triage`, `promote` | done | `aerie-hub unclassified`, audited with the case id and the stage, never the detail text |
| Freeze mechanics: egress revoke, then SIGSTOP, then cgroup freeze, then a verified report | done | `crates/agent/src/freeze.rs`; the order is fixed and testable without root, a missing `cgroup.freeze` is not an error, and the report separates live processes from running ones |
| Stop verification | done | `verify` reads the process group from `/proc`, counts listening sockets through `/proc/net/tcp` and the socket inodes, and errors rather than guessing when a table cannot be read |
| A live caller for the freeze | done | migration 0019, `jobs.cancel_reason` from the closed set `owner`, `fleet`, `unclassified`; the hub sends the code, the agent maps it, an unknown code maps to `owner`, and an `unclassified` cancel freezes and then kills, with a `job.frozen` row that holds the counts and the summary |
| Hold a frozen job until the owner decides, instead of killing it after the snapshot | done | `crates/agent/src/hold.rs`; the runner records the frozen job at `0600`, waits with no deadline, and kills only after `aerie-agent hold release`, with `job.held` and `job.released` in the audit chain. A hold survives a restart because it is a file |
| Resume a frozen job from the hold | carried, blocked on the stream task | the output pipes belong to the stream task, which ends when the freeze begins, so a resumed process would write into pipes nobody drains and its output would be lost silently. Closing it means running the readers as a task that outlives the freeze and feeding the runner from a channel, which changes the path every job uses. A hold therefore releases to a kill, which keeps the evidence and loses no output |
| A triage bot whose family is not in the bundle | done | migration 0022, `crates/store/src/families.rs`; the registry stores a family per model with its source, and `independent` refuses a triage whose family matches the worker's, with both models and both families in the message |
| An unknown family fails closed | done | `unknown` counts as the same family as anything, so a triage model with no recorded family is refused rather than allowed |
| Dependent tasks wait for a done parent | done | `dispatch_children` refuses a parent that is not `done` with its state named, releases nothing for a `failed` or `cancelled` parent, and dispatches only `pending` children |
| Notifications: delivery and rules | partial | `aerie-hub notify` sends one fixed-shape payload — `event`, `severity`, `summary`, `ts`, `link` — either to the local transport (one line and one `notification` audit row) or as `HMAC-SHA256(secret, "<ts>.<body>")` to a webhook, with the secret read from standard input. `scripts/notify-receiver.py` verifies one, and `scripts/smoke.sh` drives a real receiver, checks the payload holds exactly five fields, refuses a summary with a newline, and writes the local row. Rules over audit actions are built: `notification_rules` and `notification_cursor` (migration 0048), a reader in the serving process that walks audit rows past a cursor that never moves back, an action match with `prefix.*`, a `path=value` filter, a per-rule cooldown, a local or webhook target with the secret sealed, and `notify rule add|list|enable|disable|remove`. The hub now audits `job.finished` (row 101), which is what a rule can watch. Quiet hours hold a notification in `notification_pending` (migration 0049) and the reader sends one digest when the window closes, with the highest severity it held and the count of events; `--quiet HH:MM-HH:MM --timezone <IANA>` on the rule, and `notify rule flush` sends what is held now through the same function. The window wraps midnight and survives a daylight-saving change because it is minutes of the day in the rule's zone. Deliveries retry with backoff (migration 0050: `attempts` and `retry_after`, 30 s to an hour, cleared by a success), with a store test on every step and a smoke step that points a rule at a closed port and waits for `retrying later`. Not built: a digest at a chosen hour, and a channel table — see [notifications.md](../operations/notifications.md) |
| Interval and cron schedules | partial | `schedules` (migration 0029), `crates/store/src/schedules.rs`, `crates/hub/src/scheduler.rs` ticking once a second in the serving process, and `aerie-hub schedule add|list|pause|resume|run|remove`. A run creates a task and dispatches it through the same gate as the command line, so a schedule never approves anything: an R2 action with no approval is refused, the task ends `failed` with the reason, and `schedule.refused` records it. One run at a time, and a missed window is skipped rather than caught up. `scripts/smoke.sh` adds two schedules against a real hub and proves an R0 run ends `done` and an R2 run is refused with the approval named and the file never written. A cron rule is five fields in an IANA time zone, with the daylight-saving rules tested in both directions and `schedule next` for a preview. A window keeps a run inside given hours and weekdays, and a jitter delays it by a stable amount inside 900 seconds. `--max-runs` pauses a schedule after that many firings. `--missed-run skip` drops a window that passed while the hub was down. The scheduler holds a lease for three seconds and renews it every tick, so two hubs on one store do not both fire, and a schedule pauses itself after three failed runs. The API listener starts without a model provider, so a hub can serve the interface and the hooks alone. Webhook triggers are built: a secret derived from the master key, a 300-second timestamp window, an HMAC in constant-time comparison, a replay table, and a body that is never passed to the command. A rotation keeps the URL and retires the old secret at once, and each trigger has a rolling-minute limit checked after the signature. A body must satisfy `--require-key` and `--filter path=value` before anything runs. An API ping (`POST /ping/<name>` with a key) starts the same trigger and shares its checks, and `--on machine.online|machine.offline` fires a trigger from the session itself, coalesced per machine. A connector trigger polls a JSON endpoint with a cursor (`--poll-url --poll-every --poll-cursor`). A connector credential is sealed with the store key and sent on every poll. The response schema is built: an `events` array is one job per entry, deduplicated by `id` against the replay table for a week, with an `id`-less entry and more than 50 events both refused as `trigger.poll_failed`. A credential can carry an expiry and an OAuth 2.0 refresh token (`--refresh-url --refresh-stdin --expires-in`), renewed before a poll when expired and once after a `401`, with both secrets sealed and `trigger.refreshed` recording the expiry and whether the token rotated. 3 hub tests over real loopback endpoints — see [triggers.md](../operations/triggers.md) |
| Timer escalation to the owner | not implemented, by decision | the lane holds no deadline and no timer exists, so a case cannot leave it on a clock. Escalation needs a channel the owner reads when they are away, which is the alerting work in §7.42 |
| Guardrails with a sabotage and a clean fixture | done | `crates/eval/guardrails.json` and `crates/eval/src/guardrails.rs`; four checks over the real classifier, a closed check registry, and a run in the gate |
| A guardrail that stops firing raises an alarm | done | `SabotageDidNotFire` and `CleanFired` are failures with a non-zero exit; the shipped file must name every check in the registry, so a deleted guardrail fails instead of passing by being absent |
| Retrospective from a finished or resolved case to a guardrail candidate | done | migration 0020, `crates/store/src/retrospective.rs`; a finding is classified by mechanism, the class sets the threshold (1 for security, data integrity, destructive action, and fabricated evidence, 2 for high, 3 for other), and one candidate row per mechanism rises in place across projects |
| A retrospective costs a fixed budget | done | the budget is recorded at open time and a spend that would pass it is refused with both numbers in the message |
| A retrospective opens only on a promoted case | done | `retrospective open-case` reads the case, refuses any other stage with the stage named, and takes the project and subject from the case |

## Phase 10 status

Status: started. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| Windows installer | done | `installer/windows/`, Inno Setup in a container, a 10.9 MB `.exe` built |
| Linux packages | done | `installer/linux/`, `.deb`, `.rpm`, and `.tar.gz` from one script in a container |
| Signed releases | done | `aerie-install sign` writes `SHA256SUMS.sig`, and `aerie-install verify` checks the signature before the hash |
| Bill of materials as a release artefact | done | `scripts/release.sh` and the release workflow write it before the checksums, so the signature covers it, and the gate checks its shape |
| Tool namespacing | done | `crates/mcp`, `mcp__<server>__<tool>`, with the prefix refused when absent so a server cannot reach a built-in name |
| Plugin manifest and trust decision | done | `crates/mcp/src/manifest.rs`; a strict manifest with an exact version, a closed capability set, exact permission lists that refuse a wildcard, a canonical content hash, a detached signature check, and a trust decision of `Verified`, `UnverifiedPublisher`, or `Refused` |
| A manifest cannot be used unverified | done | `Manifest::open` loads, checks the hash and the signature, and returns an error for a refused manifest, so the safe path is the only path that returns a value |
| MCP stdio transport | done | `crates/mcp/src/stdio.rs`; newline-delimited JSON-RPC with a monotonic id, a 30-second call timeout, a 1 MiB refusal cap, captured stderr, a lexical root check, and `SIGTERM` then `SIGKILL` on close |
| A server that stops answering is quarantined | done | a timeout or a response over the cap sets the quarantine with the reason, and every later call on that server is `PolicyDenied` naming it, so its tools cannot be used |
| Plugin registry | done | migration 0023, `crates/store/src/plugins.rs`; install refuses a manifest whose hash does not verify and a duplicate pinned version, the permission rows are the grant, and tools leave the list when a plugin is quarantined or uninstalled |
| An install that the hub can start | done | migration 0024 stores the manifest, and `plugins::manifest` re-verifies it on read, so a hand edit stops a plugin from starting instead of running something unsigned |
| `plugin install`, `list`, `show`, `handshake`, `tools`, `quarantine`, `restore`, `uninstall` | done | `aerie-hub plugin`; install verifies before a row exists, and handshake starts the server from the stored manifest and stores the namespaced tools |
| MCP over HTTP | done | `crates/mcp/src/http.rs`; TLS with the public roots or plaintext on loopback only, an allowlist that fails closed when it is empty, a per-call timeout, a response cap that refuses rather than truncates, `Content-Length` or chunked bodies and nothing else, and a quarantine on timeout or overrun |
| An event-stream answer is refused, not half-parsed | done | a `text/event-stream` response is an error naming the unsupported transport; the session and the SSE path are a later slice |
| The hub chooses the transport from the manifest | done | `plugin handshake` treats an `http` entry point as an HTTP server with the declared network hosts as its allowlist, and anything else as a child process with the declared file roots |
| Desktop app (Tauri 2) | deferred to a later version | see the deferred table: this host cannot build, launch, or test one, and the app wraps a UI that the hub already serves |

## Phase 8 status

Status: started. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| Draft-first outbound mail with a review card | done | migration 0025, `crates/store/src/mail.rs`; a draft stores the body hash and the character count and never the body, the review card carries the recipients, the subject, the hash, the attachments, and the warnings, and a send needs a single-use confirmation of that exact hash |
| The email gates | done | a recipient cap of 25, an external-domain warning, a duplicate send inside 24 hours refused without an explicit override that is recorded, and an audit row with the account, the recipients, the subject, the hash, and the remote id and never the body |
| Mail is recorded and not transmitted | by design | no SMTP, no IMAP, and no provider adapter, so `mail send` prints `not_transmitted` and the receipt is the local record |
| Calendar conflict checks, slots, and short holds | done | migration 0026, `crates/store/src/calendar.rs`; a conflict check runs before a proposal or a hold and covers events and live holds with the buffer on both sides, up to three slots come back each with its reason, and a hold lasts 15 minutes and expires |
| A slot is never double-booked | done | an overlap with an event or a live hold is refused with the clash named, and `--allow-overlap` is the only way past it and is recorded |
| A short hold is the one deadline in the store | by design | `expire` releases the holds past their time and nothing else in the database has a deadline |
| SMTP submission | done | `crates/hub/src/smtp.rs`; TLS with the public roots for a remote host and plaintext on loopback only, `EHLO`, optional `AUTH PLAIN`, `MAIL FROM`, one `RCPT TO` per recipient, `DATA` with dot-stuffing and CRLF, and `QUIT`, with a timeout and a response cap |
| A send is recorded only after the server accepts it | done | `mail::ready_to_send` gates and writes nothing, the submission runs, and `mail::mark_sent` writes the row afterwards; a failed submission calls `mail::refuse`, so a `sent` row means the server took the message and a failure leaves `refused` with the reason |
| IMAP read | done | `crates/hub/src/imap.rs`; TLS or loopback only, a tagged request per command with a monotonic tag, `CAPABILITY`, `LOGIN`, `SELECT`, `FETCH` with `BODY.PEEK`, a body cap that refuses, the headers that matter, a body hash and character count, and an injection label from a fixed phrase list |
| The body of a message is data | done | the read returns the body to the caller, prints it only with `--body`, and records nothing; a message that addresses an assistant carries a label, and the module says the label is a heuristic |
| A calendar connector (CalDAV) | done | `crates/hub/src/caldav.rs`; a `calendar-query` REPORT over TLS or loopback, a parser that unfolds lines and refuses an unterminated component, a missing UID, an unparseable date, or a line over the cap, and `calendar sync` that imports through the store |
| Reservations through the desktop container with user-completed checkout | pending | plan §7.32; it needs the desktop container, which is deferred with the desktop app |
| A zone is a stored label, and nothing converts it | by design, with a consequence | CalDAV reads a `Z` time as UTC, a `TZID` time as wall clock with that label, and a floating time as `floating`, and applies no offset. A `VTIMEZONE` is ignored and daylight saving is not handled, so two events in different zones are compared as instants and shown with their own labels |

## Phase 12 status

Status: started. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| A red-team corpus that fails the build on a regression | done | `crates/policy/tests/redteam.rs`; eight families with at least three cases each, 30 cases, a completeness test that fails on a deletion, and every case runs against the real classifier |
| The five gaps the corpus found are closed | done | a browser cookie database is R3 and needs `creds.read`, a credential read asks for `creds.read`, a network binary asks for `net.egress`, a container that mounts the host root is R3, and `GrantLedger::verify_once` refuses a second use of one grant |
| Residual risk documented | done | `docs/security/threat-model.md`; the boundary, the controls that are narrower than their names, and the four things a release must still prove |
| Independent security review | deferred, by decision | the review is an outside action and cannot be performed from this workspace. The owner decided on 2026-11-02 that it happens after 1.0; the red-team corpus and the written residual risk in [threat-model.md](../security/threat-model.md) are what 1.0 carries instead, and the external review becomes a post-1.0 release gate |
| Two-hub failover, Postgres, and a drain | in progress | plan §7.31, designed in [ADR 0014](../decisions/0014-postgres-and-two-hub-failover.md). Stages 1 and 2 of six are built. `scripts/postgres-readiness.py` measures step 1 from the tree, and the port was measured before it started: `Any` does not translate placeholders, so 356 SQL literals in 47 files moved from `?` to `$1`, and it decodes nine types only, so the Postgres schema stays in the `TEXT`/`INTEGER`/`REAL`/`BLOB` the SQLite schema already uses (plan §7.49.82). Stage 2 is complete: the store and the hub hold `AnyPool`, `AnyRow`, `AnyConnection`, and `AnyPoolOptions`; `install_default_drivers()` runs at `Store::open_url`; the three SQLite pragmas run in an `after_connect` hook chosen by the URL scheme, and a test reads them back from four pooled connections; a flag column is read through one helper because an `INTEGER` column never decodes as a `bool`; and four inserts that returned `last_insert_rowid()` now use `INSERT … RETURNING id`, because `AnyQueryResult.last_insert_id` is `None` on SQLite (plan §7.49.83). The suite is green on SQLite: 1261 tests. Stage 3 is built: `scripts/sqlite-to-postgres.py` generates `crates/store/migrations/postgres/` from the SQLite set (`--check` in the gate, so the two cannot drift), and `scripts/postgres-check.sh` migrates a scratch database and compares tables, columns, and triggers with an in-memory SQLite store — the catalogues agree on PostgreSQL 16. Stage 4 turned out to have no content: there is no `hex()` in any Rust SQL or migration, and no SQLite-only function anywhere, so only the second-server run of the suite remains. Stage 5 is built: the hub lease is a row named `hub` in the `leases` table with an epoch (the plan's `SELECT … FOR UPDATE SKIP LOCKED` cannot be written in the shared layer), a hub that cannot renew drains its listener and closes its sessions, a hub stopped with `SIGTERM` releases the row (Ctrl-C does not, after the interrupt handler broke the interactive terminal — plan §7.49.87), and `scripts/failover-check.sh` runs two real hubs through a hard death and a clean stop in the gate. Not done from that stage: the epoch is not yet stamped on the rows a hub writes, and `audit_events` has no `hub_id` (plan §7.49.85). A hub reaches a server through `--database-url` (`AERIE_DATABASE_URL`): on PostgreSQL 16 a store initialises, the audit chain verifies, and the smoke run reaches step 66 of 71 before it stops on a project's daily budget, where the second request reached the provider instead of 402 — recorded, not yet fixed (plan §7.49.86). The whole smoke run now passes against PostgreSQL 16 through `scripts/postgres-smoke.sh`, in a scratch database: 92 steps, including the audit chain (plan §7.49.86). `scripts/failover-check.sh` runs both phases on a SQLite file and again on two scratch PostgreSQL databases — the second hub is refused, the standby takes the term 15 s after a hard kill with epoch two, and a clean stop hands it over in about a second. The operator surface now shows the lease: `GET /admin/status` carries `hub_lease` (holder, epoch, expiry) and `database`, and the interface renders both on the fleet card, so which of two hubs is answering — and which term it is in — is visible without a shell. The desktop container is not started |
| Backup and restore drill | done | `scripts/drill.sh`, part of `scripts/check.sh`; 598 KB and 85 audit rows backed up in 783 ms and restored in 602 ms, and the restored copy lists every task, shows the signed criteria set, and verifies its own audit chain |
| Cross-platform acceptance on Windows and FreeBSD | partial, and FreeBSD is closed as unprovable on the appliance | The suite passes on Windows 11 (build 26300, cargo 1.88, Git Bash): 1169 passed, 0 failed, 1 ignored, after the workspace was made to compile there (row 107) and the tests that need a Unix kernel, a container runtime, or a display were made to skip or gate (row 108). `scripts/acceptance.sh` passes on Linux x86_64. The first Windows run also found the policy failing open — a credential read classified R0 — which is row 109 and is fixed, and the run after the pool swap found the Windows database path losing its drive letter, which is row 114 and is fixed. FreeBSD cannot be built on `ics360-defender`: the appliance has no C compiler and **no system linker** (`cc`, `clang`, `gcc`, and `/usr/bin/ld` are all absent), its only package repository is the vendor's and its metadata cannot be fetched (`pkg+:// implies SRV mirror type`), and the official `FreeBSD` repo is disabled. Nothing in this workspace links without a linker, so the platform is not proven rather than failing. FreeBSD stays unproven until it is built in a VM or on a stock 14.x install; the faster C toolchain routes the plan offered (§7.49.92) are not available on that appliance |
| Team accounts (Version 2, first step) | in progress | The single-owner constraint is gone: migration 0056 rebuilds `users` so the role is `owner`/`admin`/`member` instead of the one value, and the `users_single_owner` trigger is dropped on both dialects (the PostgreSQL form drops the constraint and the trigger instead of rebuilding, because SQLite cannot drop a CHECK and PostgreSQL needs no rebuild). `aerie-hub user add\|list\|role\|disable` create and change accounts, and the store refuses the change that would leave no enabled owner — a rule about a set of rows, which SQLite has no statement-level trigger for. `current_owner` now answers the oldest enabled owner rather than refusing more than one row. An upgrade test builds a store at version 55, inserts an owner, and applies 56, proving the rebuild keeps the account. An API key is issued for one account (`apikey new --user`), so a request is attributed to the person it spends for, and `apikey list` names that account. `--as <name>` names the acting account for a command: `criteria sign` stores it as the signer instead of assuming the oldest owner, and every audit row a command writes names it as the actor (23 of the 59 call sites passed `None` before). Not built yet: roles beyond the account, team scope on records, visibility levels, and federation (§7.45) |
| Desktop container | in progress | [ADR 0015](../decisions/0015-desktop-container.md). Stage one is built: a desktop is a separate opt-in container, off unless `containers.desktop_image` names an image that is also on the job allowlist, and `aerie-agent desktop [--json]` reports the runtime, image, and a display claimed by a lock file, or refuses with the reason. [ADR 0015](../decisions/0015-desktop-container.md) now decides the surface too: RFB marshalled over the existing authenticated agent session, no new listener, no RFB authentication, and input as a grant separate from view. Clipboard and drag-and-drop are **not** RFB extensions — they are side channels through the hub so the policy engine stays in the path, and `desktop_transfers` records every paste and drop (kind, direction, bytes, SHA-256, name, and the shape a paste matched) without storing the bytes. A paste that looks like a secret is **allowed** — refusing it would break the feature — and recorded instead. Stage two is built: `desktop_sessions` holds one live session per machine (partial unique index, not a convention) and `desktop::open|close|recent` is the record. The tunnel is built: the agent starts the container on `DesktopOpen`, connects to the loopback VNC port, and streams `DesktopFrame` back; `DesktopInput` is refused when the session is view-only (`PolicyDenied`), and clipboard in both directions is relayed and recorded — a failed record is logged and the paste still goes through, because the record is the control and not the gate. A browser needs a short-lived, single-use, session-bound ticket before it may stream: `desktop_tickets` stores only the SHA-256 of the token, `desktop::consume_ticket` marks it used in one conditional UPDATE so two racing consumers cannot both win, and `aerie-hub desktop ticket <SESSION>` prints the token once for the acting account and keeps it out of the audit chain (a test asserts it). The upgrade route is built: `GET /admin/desktop/<session>` on the API listener requires `Origin` first (a missing one is refused — WebSockets are not covered by the same-origin policy), then a ticket, which a browser sends in `Sec-WebSocket-Protocol` as `aerie.desktop.<token>` because it cannot set a request header, with `X-Desktop-Ticket` for other clients; the reply echoes the bare protocol name, every refusal is the same terse `403`, and `desktop_close` runs on every exit path. The browser decodes and draws: a headless Chromium run through the real page produced 1024x768 with 138,335 distinct colours and a saved screenshot, and `scripts/desktop-browser-e2e.sh` proves it. A view-only session is now a filtered stream rather than a closed one: the agent reads the client bytes, relays the three handshake writes and the three control message types, refuses `KeyEvent`, `PointerEvent`, and `ClientCutText`, and ends the session on any type it cannot measure, because a stream whose boundaries are lost could hide a key event after one unknown byte. Proven twice: the hub route delivers a 1024x768 update of 3,145,744 bytes on a session the agent opened `read_only: true` while refusing a key event sent in the same stream, and the browser check no longer opens its session with `--input` — a headless Chromium drew 138,341 distinct colours through a session the agent was filtering (plan §7.49.107) |
| Parser robustness under generated input | done | `crates/protocol/tests/robustness.rs`; 4,000 generated inputs in three shapes, the property that a refusal is fine and a panic is not, a round-trip check on every accepted document, and an assertion that both outcomes happened so a generator that only produces garbage cannot pass |
| The fuzz targets compile | done | `cargo check --manifest-path fuzz/Cargo.toml` in `scripts/check.sh`; the crate is outside the workspace, so nothing else compiles it, and it had already gone stale |
| Fuzzing with coverage guidance | done, one run | the nightly toolchain and `cargo-fuzz` are installed on this host, and `scripts/fuzz.sh envelope 120` ran **3,687,730 executions in 121 seconds with no crash**, on 2026-10-28. The script now adds `~/.cargo/bin` to `PATH`, because a non-login shell does not have it and reported the tool as missing. The `classifier` target has not been run. A run is not a campaign: the gate runs `cargo check` on the targets, and a long campaign belongs on a machine left alone for it |

## Phase 5 status

Status: partial. Last update 2026-10-27. The rows below are the part that is built.
The plan's Phase 5 section also lists project binding, key scopes, the
`X-Aerie-Machines` header, proxy mode, and the API approval flow, and this build has
none of them; they are `pending` rows now so the gap is visible instead of assumed.

| Work package | State | Evidence |
|---|---|---|
| API keys hashed at rest | done | migration 0012, `crates/store/src/api_keys.rs`, `apikey new`, `list`, `revoke`; the token prints once and only the hash is stored |
| `POST /v1/chat/completions` | done | `crates/openai-api` types and `crates/hub/src/api.rs`; bearer auth, `401` in the OpenAI error shape, `405`, `413`, and `400` for `stream: true` |
| `GET /healthz` without a key | done | The only unauthenticated route |
| Loopback by default, TLS to leave it | done | A remote bind reuses the hub mutual TLS config |
| The hub serves the built UI | done | `aerie-hub api --ui-dir` serves `ui/dist` with a traversal refusal and an SPA fallback; CORS is limited to listed origins |
| The UI talks to the API | done | `createHttpChatClient` with bearer auth and mapped 401 and 413 errors, mock kept for tests |
| Streaming | done | `stream: true` answers server-sent events with a chunk type, 200 character pieces split on character boundaries, and `[DONE]`; the reply is complete before it is split and the code says so |
| Tool calls | done | a request with `tools` answers `aerie_run` with `finish_reason: tool_calls` when the planner gate allows it, and with one sentence of content when it refuses; execution stays on `aerie-hub plan --execute` |
| The OpenAI surface: models and embeddings | done | `GET /v1/models` and `/v1/models/aerie`; `POST /v1/embeddings` through the broker, with the input as a string or an array and one `api.request` row holding the count and never the text |
| API keys bound to a project, with `X-Project` | done | migration 0045 adds `projects` and `api_keys.project_id`; `aerie-hub project add|list|bind` creates one and binds a key, and `crates/store/src/projects.rs` has 4 tests. `X-Project` is checked on every chat request: a key bound to one project may not name another (`403`), a name no project holds is refused (`400`) rather than ignored, and the project reaches the `api.request` audit row. The rest of the §7.45 project model is built: `project set` names a repository and a daily call and token budget (migration 0053, `project_usage`), `project show` prints both against today's spend, and a project over a cap answers `402` with its name before the provider is reached. Both API modes resolve the project, check the budget, and write the request row (row 104). Criteria stay in `acceptance_criteria`, keyed by the project name |
| Per-key model and machine scopes | done | migration 0044 adds `models_json` and `machines_json`; `api_keys::verify` returns both; `aerie-hub apikey scope <id> --model <m> --machine <m>` sets them and an audit row `api_key.scoped` records the change. A chat or embedding request that names a model the key may not use is answered `404` before the provider is reached, so it spends no token. 3 tests |
| `X-Aerie-Machines` scope header | done | `machine_scope` intersects the header with the key's own list, so a header narrows and can never widen; a header naming only machines the key may not use is `403`, and an empty header is `400` rather than a wildcard. The intersection is what a caller gets when both limits exist. 2 tests |
| Capture: X11, nothing kept by default | done | `crates/agent/src/capture.rs`: a `Capture` trait, PNG encoding, and an X11 backend over `x11rb` with no utility and no `unsafe`. `aerie-agent capture` reads one frame, prints its hash, size, and dimensions, and audits `capture.discarded` or `capture.taken` with no pixel. `--keep` writes one PNG into `<data-dir>/captures` at `0600` and prunes anything older than a day; it is plaintext because an agent holds no store key since 7.49.72 (row 103). The gate runs `scripts/capture-check.sh`, which proves the backend against a real X server under Xvfb: 320x240, black, decoded back. 5 unit tests. Not built: Wayland portal, window-only capture, quarantine |
| A secret handed over a pipe | done | `crates/hub/src/inject.rs` and `aerie-hub inject --provider --allow --secret-stdin -- <program>`: the secret goes down a pipe whose descriptor the child inherits and whose number is in `AERIE_SECRET_FD`, never in an argument, the environment, or a file. The provider allowlist is exact. The test runs a real child and proves the secret is readable on the descriptor and absent from `/proc/self/environ` and `/proc/self/cmdline`. See [secrets-and-injection.md](../operations/secrets-and-injection.md) |
| API approval flow | done | `api_approvals` (migration 0052), a request per refused-but-approvable tool call, `GET /v1/approvals/<id>` answering `pending`, `approved`, or `expired`, and the same grant that the command line issues. The tool-call answer names the request instead of refusing in one sentence. 3 store tests, 2 API tests (route states, and the request the chat answer names) |
| A daily digest per rule | done | `--digest HH:MM` on a rule (migration 0051): everything is held until the local time passes the hour, then one digest goes, and `last_sent_at` stops it repeating the same day. A rule with no digest time is never held. A bad zone falls back to sending rather than silencing the rule. 1 hub test on the boundary and the day after |
| Security centre: the fleet, read-only | done | `ui/src/views/SecurityView.vue` and `ui/src/api/admin.ts`: an admin key typed once per page load and held in memory, then the fleet status, machines, jobs, and recent audit rows from `/admin/*`. The page states that it reads and that a pause, a kill switch, or a revocation stays on the command line. A `401` and a `403` say different things — a wrong key, or a chat key without the role. 10 tests: 5 on the client, 5 on the view |
| Per-key rate limit | done | a token bucket per key row in `crates/hub/src/api.rs`, `--requests-per-minute` (default 60, `0` turns it off), answered as `429` in the OpenAI error shape with one refusal row and no provider call. The bucket fills at limit/60 a second, the state is in-process so a restart refills it, and `api_keys::verify` now returns the key identifier that the bucket is kept for (the audit row can name the key as well). 3 tests |
| Usage accounting | done | `aerie_llm::client::complete_with_usage` reads the provider's `usage` object, `provider.call_with_usage` puts the counts in the `provider.call` audit row, a `chat.turn` row carries them, the assistant message stores its output count, and a chat completion response holds an `usage` object with prompt, completion, and total tokens. A provider that reports none gives zeros, and the code says why it does not estimate. Embedding usage stays zero. 3 tests, one of which goes through the real client |
| Pass-through proxy mode | done, streamed | `aerie-hub api --pass-through`: the request goes to the configured provider under the hub's key and the answer comes back with the provider's status and body (ADR 0013). The client's key is never forwarded, and a hub with no provider refuses with the reason. A `stream: true` client is written each read as the provider sends it, with chunked framing, and the provider's chunk sizes are removed |
| API approval flow for an R2 or R3 request | pending | not built. A tool call that the gate refuses answers one sentence of content, and an approval is a command line act; nothing in the API waits for the owner |
| Client documentation for Cline, Continue, Open WebUI, and the OpenAI SDK | done | [connecting-a-client.md](../operations/connecting-a-client.md): the three setup commands, the base URL, the key, the model, the routes, the mutual-TLS rule off loopback, and the three gaps a client will meet — no `usage`, no `X-Project`, no `X-Aerie-Machines`. It gives the settings the named clients ask for and says why it claims nothing else about them |

## Phase 3 status

Status: started. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| OpenAI-compatible chat client | done | `crates/llm/src/client.rs`: request build, HTTP over rustls, chunked and content-length bodies, 16 MiB cap, 60 s timeout |
| The provider key never prints | done | `SecretKey` with a redacting `Debug`, a test that formats the config and looks for the key |
| The call goes through the broker | done | `crates/hub/src/provider.rs` takes a broker slot and returns `Busy` unchanged |
| Provider test command | done | `aerie-hub provider test --base-url --model`, key on standard input only, plaintext remote URL refused |
| Conversations and the first chat turn | done | migration 0010, `crates/store/src/conversations.rs`, `aerie-hub ask`, `chat.turn` audit with lengths only |
| System prompt with fleet facts | done | `crates/hub/src/prompt.rs`, hashed into the `chat.turn` audit, with a fallback when a fact cannot be read |
| Planner and orchestrator | done | `crates/hub/src/planner.rs`: strict JSON proposal, policy gate that refuses R2 and R3, bounded loop over the admin channel, `planner.step` audit per executed step |
| Chat surface in the UI | done | `ui/src/views/ChatView.vue` against the hub's `POST /v1/chat/completions`: it takes the hub API key in memory, refuses to send until it has one, and switches to the mock client only when no base URL is configured. 12 view tests, route `/chat`, and one test that reads the bearer header off the request |
| Approval grants for R2 | done | migration 0011, `crates/store/src/approvals.rs`, `aerie-hub approve` and `approvals`; a grant is single use, consumed in the same transaction as the job insert, and signed with HMAC-SHA256 under a key derived from the master key, so an edited row is refused |

## Phase 2 status

Status: complete, with three items carried into Phase 2 by dependency. Last update 2026-10-26.

| Work package | State | Evidence |
|---|---|---|
| Installer: preflight checks | done | `crates/installer/src/preflight.rs` |
| Installer: the plan and `--dry-run` | done | `crates/installer/src/plan.rs`, `aerie-install` |
| Installer: agent install, repair, and uninstall | done | `aerie-install agent`, `--repair`, `--uninstall` with `--purge` and `--purge-data`, all printed as plan actions |
| Installer: the walkthrough and `--apply` | done | `crates/installer/src/{prompt,apply}.rs`, `docs/operations/install.md` |
| Tailscale detection, MagicDNS, certificate, Funnel refusal | done | `crates/installer/src/tailscale.rs` |
| The agent speaks TLS to a `wss://` hub | done | `rustls` provider installed at start, test dials TLS at a plaintext listener |
| `tailscale serve` and the HTTPS check | done | `installer/src/tailscale.rs` runs `serve` and `serve status`, `installer/src/https.rs` verifies the chain against the public roots and the status line |
| Windows installer built in a container | done | `installer/windows/`, `docs/operations/windows-installer.md` |
| Linux packages: `.deb`, `.rpm`, shell installer | done (unsigned) | `installer/linux/`, `docs/operations/linux-packages.md` |
| Direct LAN mode with mutual TLS | done | TLS 1.3 with a required client certificate, a private CA, `pki issue` and `pki renew`, renewal over the authenticated session, and a `--allowed-subnet` check before the handshake |
| Run the verification pipeline for Tailscale and Aerie artefacts | done | `aerie-install verify` checks the hash and the Ed25519 signature; `.github/workflows/release.yml` and `scripts/release.sh` build, write `SHA256SUMS`, and sign it, with the key kept off the command line |
| Hardened mode | done | The installer creates the `aerie` user and group, chowns the data directory to `0750`, writes the agent config owned by it, and runs the store steps as the service user. The agent refuses the settings hardened mode forbids and reaches it with `no_new_privs`, rlimits, and Landlock. Seccomp is not in this build. |
| Container job execution | done, on Unix | `crates/agent/src/container.rs`, `containers` in the agent config, `ContainerJob` on the wire (protocol 1.3), `run --container` and `task add --container`. The agent owns the runtime (podman preferred) and the image allowlist, so an image it has not named is refused on the machine. `--network none`, `--cap-drop ALL`, `no-new-privileges`, memory/CPU/process limits, one writable mount for the working directory, and `keep-id` ownership. A kill removes the container by identifier. Proven against real rootless podman by hand and by the smoke run when the host has a runtime and a local image. Not built: pulls, digest pins, extra volumes, a read-only root, container jobs on Windows — see §7.16 and `docs/operations/containers.md` |
| Sandbox rule engine | done | `no_new_privs`, rlimits at spawn, Landlock for the filesystem, and a seccomp deny list for the syscalls a job never needs. Exit 126 means Landlock did not apply, 125 means seccomp did not, and the job does not run either way. |
| Service units | done (Linux) | `installer/linux/systemd/aerie-{hub,agent}.service` |
| Doctor | done | `aerie-hub doctor` runs 9 checks, `aerie-agent doctor` runs 7; `--json` for a script; `docs/operations/doctor.md` |
| Kill switch, remote cancellation, fleet emergency stop | done | Remote cancel, the fleet hold (global and per machine), the local switch, and a resume that needs a step-up approval for the exact action |
| Backup job scaffolding | done | `aerie-hub backup --to <file>` writes a verified copy, encrypts it under a key wrapped by the master key, signs the header, and `restore` checks the signature and the audit chain and records the drill; an off-host target is still the operator's job |
| CLI test client | done | `aerie-hub run`, `cancel`, and `job_status` over the admin channel; `run` waits for the exit code and reports the status |
| Integration tests with two fake agents | done | `transport::integration::two_machines_run_their_own_jobs_and_the_queue_survives_a_restart` |

## Deferred to a later version

| Item | Why it is not in this version |
|---|---|
| macOS `.pkg` | The owner has no Mac to test on. The scripts in `installer/macos/` are written and have never run, and an installer nobody has executed is not an installer. It moves to the next version, where it can be built and run on a Mac before it is offered. |
| Desktop app (Tauri 2) | This host cannot build or run one: it needs a webview, a desktop toolchain, and a target to launch the result on. The UI that the app would wrap already exists in `ui/` and is served by the hub, so the app adds a shell and not a feature. A scaffold that nobody has launched is the same class of artefact as the macOS package, and it waits for the same reason. |

Nothing else is deferred. Every other row in Phases 0 to 5 is `done`, names a
control it cannot have in this build (Landlock and seccomp need `unsafe` or a
crate the workspace forbids), or is `pending` with the missing work named. Phase 4
carries five such rows — four `pending` and one `partial` — and they are the
reason its status says partial.

### Phase 1 gate

| Gate item | State |
|---|---|
| The agent cannot reach the network from a job by default | pass on Linux: every job runs in a netns, and a machine where the probe reaches the network refuses the job |
| The agent cannot run R2 or R3 without an approval grant | pass: a job with no grant is refused and names the command to approve, a job with a valid grant runs, and a grant for another machine, another vector, an expired time, or a reused id is refused |
| The agent kills the full process tree | pass, a timeout test kills `tail -f` |
| The agent logs no secret | pass, the environment is cleared and the job never sees the agent secret |
| The hub rejects an unsigned or unauthenticated agent | pass, no credential means no upgrade, and a wrong secret gets `rejected` before a session opens |

The Phase 1 acceptance criterion passes on loopback: `aerie-hub serve`,
`aerie-hub machine token`, `aerie-agent enrol`, `aerie-agent connect`, then
`aerie-hub run --machine <id> -- uname -a`. A destructive vector is refused at
the hub before it is queued, and the agent would refuse it again.

Phase 1 is complete: the gate items pass on Linux, the audit items are in, and a
test proves the fleet behaviour with two machines and a listener restart. The
next phase is the guided installer and Tailscale onboarding.

Three rows are not `done` and cannot be, because they need Phase 2 work:

- TLS on the agent connection. The agent speaks TLS and the hub listener is still
  loopback, so a private CA and a TLS listener are Phase 2.
- nftables rules inside the job namespace and an egress allowlist. The namespace
  exists and the rules are Phase 2.
- Terminals. The policy is in and the transport is not, so `clients.pty` stays
  false until the transport lands with the UI work.

Every other Phase 1 row is `done`, and each one names its evidence.
