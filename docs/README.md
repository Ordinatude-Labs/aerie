# Aerie documentation

Status: draft.

This folder is the design source of record. A code change that alters behaviour updates the matching document in the same pull request.

## Reading order

1. [Plan](plan/implementation-plan.md): the full design. Start here.
2. [Phase plan](plan/phases.md): the phase gates and the dependency order.
3. [Architecture overview](architecture/overview.md): components, trust boundaries, and data flow.
4. Security: [threat model](security/threat-model.md), [capabilities](security/capabilities.md), [approvals](security/approvals.md), [egress and sandbox](security/egress-and-sandbox.md).
5. Components and features, as needed for the task.
6. [Decisions](decisions/README.md): why the main choices were made.

## Status values

- `draft`: written, not yet reviewed at a phase gate.
- `accepted`: reviewed and agreed; implementation may start.
- `implemented`: the code exists and the document matches it.

## Plan

| Document | Purpose |
|---|---|
| [implementation-plan.md](plan/implementation-plan.md) | Full design: problem, architecture, components, data model, UI, phases, security, threats, risks, decisions, appendices. |
| [phases.md](plan/phases.md) | Phase list with goal and dependencies. |

## Architecture

| Document | Purpose |
|---|---|
| [overview.md](architecture/overview.md) | Hub, agents, trust boundaries, data flow. |
| [protocol.md](architecture/protocol.md) | Wire protocol, versions, message families. |
| [data-model.md](architecture/data-model.md) | Tables, ownership, retention. |
| [ui.md](architecture/ui.md) | Layout, interaction, visual language, stack. |

## Security

| Document | Purpose |
|---|---|
| [threat-model.md](security/threat-model.md) | Assets, adversaries, mitigations. |
| [capabilities.md](security/capabilities.md) | Capability classes and risk classes R0 to R3. |
| [approvals.md](security/approvals.md) | Signed, single-use, action-bound grants. |
| [persistence-guard.md](security/persistence-guard.md) | The baseline and the revert of an unapproved persistence change, with the latency it does not hide. |
| [supply-chain.md](security/supply-chain.md) | Install verification, signatures, SBOM, updates. |
| [asset-protection.md](security/asset-protection.md) | Key hierarchy, envelope encryption, unlock methods, rotation, loss. |
| [screenshot-and-media.md](security/screenshot-and-media.md) | Capture, the clipboard, input injection, sensitive-data handling, and what is not built. |
| [egress-and-sandbox.md](security/egress-and-sandbox.md) | Egress policy, sandbox floors, backends. |

## Components

| Document | Purpose |
|---|---|
| [hub.md](components/hub.md) | Control plane. |
| [agent.md](components/agent.md) | Machine daemon. |
| [providers-and-projects.md](components/providers-and-projects.md) | Providers, keys, projects, fit detection. |
| [orchestrator.md](components/orchestrator.md) | Planner loop, tools, queue, steering. |
| [policy.md](components/policy.md) | Command classification and decision resolution. |
| [docs/components/plugins-and-mcp.md](components/plugins-and-mcp.md) | Plugins and MCP. Domain packs are not built. |
| [secrets.md](components/secrets.md) | Secret requests and injection. |
| [quality-gate.md](components/quality-gate.md) | Criteria, guards, evidence, reviewers. |

## Quality

| Document | Purpose |
|---|---|
| [acceptance-criteria.md](quality/acceptance-criteria.md) | Criterion format, signing, hashing, gaps. |
| [state-machines.md](quality/state-machines.md) | Machine format, guards, budgets, journal. |
| [evidence-bundles.md](quality/evidence-bundles.md) | Bundle schema, hashes, claim matching. |
| [reviewer-independence.md](quality/reviewer-independence.md) | Family separation, holdouts, planted defects. |
| [autonomy-ladder.md](quality/autonomy-ladder.md) | Thresholds to remove a review gate, and reset rules. |
| [unknown-failures.md](quality/unknown-failures.md) | Freeze, snapshot, triage, promote. |
| [guardrails.md](quality/guardrails.md) | Registry, fixtures, retirement. |
| [watch-system.md](quality/watch-system.md) | Detectors, severities, alerts, drills. |
| [desktop-usability-review.md](quality/desktop-usability-review.md) | The desktop review, its findings, and the phased remediation plan. |
| [usability-improvement-plan.md](quality/usability-improvement-plan.md) | The score-gap plan that turns the review findings into waves and acceptance checks. |

## Features

| Document | Purpose |
|---|---|
| [scheduling-and-triggers.md](features/scheduling-and-triggers.md) | Schedules and event triggers. |
| [agent-messaging.md](features/agent-messaging.md) | Agent-to-agent messages and human relay. The mailbox is built (direct and human only); squads, roles and broadcast are not, because there are no squads yet. |
| [squads.md](features/squads.md) | Role bots in a shared workspace. Resumed by [ADR 0047](decisions/0047-phase-7-is-resumed.md); the usage profile and the bots it names are built (§7.49.278). |
| [signed-transfers.md](features/signed-transfers.md) | Signed file transfer between machines. |
| [updates.md](features/updates.md) | Signed releases, canary, rollback. |
| [desktop-containers.md](features/desktop-containers.md) | Headless Linux desktop and user takeover. |
| [hub-view.md](features/hub-view.md) | The 2D hub map and optional 3D orbit, with the GPU budget. Design; the 2D view ships first. |
| [hub-broadcast.md](features/hub-broadcast.md) | The read-only TV/Plex stream: HLS, HDHomeRun-compatible MPEG-TS, WebRTC, encoding cost, and access. Design. |
| [management-dashboard.md](features/management-dashboard.md) | The manager dashboard, the usage ledger, cost/context badges, and team/agent/cost breakdowns. Design. |
| [key-pool.md](features/key-pool.md) | Provider key pool: selection, caps, quarantine, the Manage keys drawer, and its API. Design. |
| [resource-broker.md](features/resource-broker.md) | Cross-machine resource discovery and grants. |
| [mobile.md](features/mobile.md) | Why the mobile track is dropped, and what a phone user gets instead. |
| [assistant-actions.md](features/assistant-actions.md) | Email, calendar, scheduling, reservations. |
| [memory.md](features/memory.md) | Long-term memory with citations. Built as far as the store, the tools and the switch: no embeddings, no window list, no expiry sweep yet. |
| [notifications.md](features/notifications.md) | Escalation and human handoff. |
| [governance.md](features/governance.md) | Versioned policy, replay, audit export. |
| [workspace-hygiene.md](features/workspace-hygiene.md) | Disk and context pressure, cleanup, compaction. |
| [teams-v2.md](features/teams-v2.md) | Teams, roles, grants, requests, federation. |

## Operations

| Document | Purpose |
|---|---|
| [install.md](operations/install.md) | Guided hub and agent setup, and the acceptance check for a second machine. |
| [tailscale.md](operations/tailscale.md) | Tailscale setup and verification. |
| [direct-lan.md](operations/direct-lan.md) | Direct LAN mode with mutual TLS: the listener, the private CA, issuance, renewal, and the subnet allowlist. |
| [doctor.md](operations/doctor.md) | Pre-flight and post-change checks. |
| [backup-and-restore.md](operations/backup-and-restore.md) | An encrypted, signed copy of the database, the restore path, and the drill the doctor reads. |
| [upgrade-and-rollback.md](operations/upgrade-and-rollback.md) | Upgrade and rollback. |
| [audit-export.md](operations/audit-export.md) | An immutable audit export with a signed manifest: how to write one, how to check one, and what it does not do. |
| [admin-api.md](operations/admin-api.md) | The read-only admin surface the interface calls: the admin key, the four routes, and what it refuses to do. |
| [triggers.md](operations/triggers.md) | Webhook triggers: the signature, the replay window, the answers, and what a trigger cannot do. |
| [containers.md](operations/containers.md) | Running a job in a container: the agent's image allowlist, the flags it sets, and what is not built. |
| [schedules.md](operations/schedules.md) | Interval schedules: what fires, what the approval gate still stops, and what is not built. |
| [tools.md](operations/tools.md) | What the assistant can do, what each tool will not do, the four answers to a privilege card, and what a grant binds to. |
| [memory.md](operations/memory.md) | Long-term memory: the five kinds, the five scopes, the source on every entry, redaction before storage, and the per-conversation switch that keeps memory out of a provider. |
| [workspace.md](operations/workspace.md) | A squad's shared workspace: the version on every write, the real diff, the 30-second lock, the append-only files, and why a workspace file is data and not an instruction. |
| [messaging.md](operations/messaging.md) | The mailbox: the envelope a message carries, idempotency on its identifier, the body limit and secret scan, who may write `origin`, and what a message cannot do. |
| [profiles.md](operations/profiles.md) | Usage profiles: the first-run question, the bots it names, the six feature toggles and the two they govern today, the squad cap, and the promote and collapse rules. |
| [projects.md](operations/projects.md) | A project: the repository it names, its daily budget, the `402` when the budget is spent, and the attribution both API modes make. |
| [connecting-a-client.md](operations/connecting-a-client.md) | The base URL, the key, the model, and the three places where the OpenAI-compatible surface is narrower than OpenAI's. |
| [windows-installer.md](operations/windows-installer.md) | The Windows installer: what it does, how to build it in a container, and how to sign it. |
| [linux-packages.md](operations/linux-packages.md) | The Debian package, the RPM, and the shell installer. |
| [macos-package.md](operations/macos-package.md) | The macOS `.pkg`: written, never run, and deferred to the next version. |
| [desktop-app.md](operations/desktop-app.md) | The window: its seven surfaces, the first run, changing the provider and the key without a restart, and the master key. |
| [dependency-security-review.md](operations/dependency-security-review.md) | The dependency bumps that closed advisories, and the accepted chrono/chrono-tz risk with its exit condition. |

## Decisions

| Document | Purpose |
|---|---|
| [decisions/README.md](decisions/README.md) | ADR index and format. |

## Appendix

| Document | Purpose |
|---|---|
| [tailscale-acl.md](appendix/tailscale-acl.md) | Example ACL for a single-owner tailnet. |
| [workflow-mapping.md](appendix/workflow-mapping.md) | Reference workflow mapped to Aerie parts. |
| [backlog.md](appendix/backlog.md) | Candidates that are not yet committed. |
| [v2-multi-user.md](appendix/v2-multi-user.md) | Deferred multi-user items. |
| [gemini-audit-2026-10-25.md](appendix/gemini-audit-2026-10-25.md) | External review, as received. Response in plan section 7.48. |

## How to read the plan after a build

Two sections record what the implementation proved and what it corrected in the
plan. Read them before you trust an earlier section.

- 7.47: the foundation build. The master key, the risk floor, and the hard deny
  matching all changed as a result of working code.
- 7.49: the Phase 1 execution baseline. The secret hashing rule, the refusal
  behaviour, and the log stream changed.

Section 7.49 is also the running findings log. When a build, a test, or a review
teaches something the plan did not say, add it there and update the section that
the finding changes. A finding that stays in a chat message is lost.

## Build and test containers

| Document | Purpose |
|---|---|
| [devcontainer/tpm/README.md](../devcontainer/tpm/README.md) | TSS 2.0 libraries and a software TPM, for the TPM backend |

## Conventions

- Every document starts with `Status:`.
- A decision that is not obvious gets an ADR. A finding that changes the plan goes in section 7.49 of the plan and in the section it changes.
- Every defect the build finds gets a numbered row in plan 7.49.2, even when a later subsection tells the whole story. The table is the index; a defect that lives only in a commit message is lost on the next clone.
- Diagrams use Mermaid, so they render on the repository page.
- A document holds no secret, no real token, no private hostname, and no personal email address. Examples use placeholders.
