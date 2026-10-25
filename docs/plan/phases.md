# Phase plan

Status: draft.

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
| 13 | Teams and cross-user collaboration (Version 2, after 1.0) | let an owner invite other people to a shared project without ever sharing a credential or spending another person's tokens without consent. | Phase 12. Optional. Not part of initial setup |

## Detail

The full work packages, deliverables, security gates, and acceptance checks are in the design source:

- [12. Detailed phase plan](implementation-plan.md#12-detailed-phase-plan)
