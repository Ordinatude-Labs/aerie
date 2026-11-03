# 0005: Federated teams for version 2

Status: draft (Version 2, not in release 1.0).

Parent: [docs/README.md](../README.md).

## Context

Version 1 serves one owner. A later version should let that owner invite other people to a shared project and give them roles. Two constraints shape the design:

- No user may spend tokens on another user's request without an explicit confirmation.
- A person's own credentials and private data must stay under that person's control.

A single shared hub with shared credentials breaks both constraints, because the hub operator can read the traffic and one key pays for everyone.

## Decision

Version 2 adds teams as an optional layer above the owner account, with a federated default.

- Every user keeps their own provider credentials. Credentials are never pooled, copied, or shared.
- A cross-user model call needs an approval from the user who pays. The approval is bound to the request and carries a scope: once, task, project, or standing with a cap.
- A provider grant is scoped: one provider instance, a model allowlist, and hard caps. A grant can allow a local Ollama instance and deny a hosted paid provider.
- Roles are data, not code: `team_owner`, `project_owner`, `maintainer`, `contributor`, `reviewer`, `stakeholder`, and `guest`.
- Separation of duties is enforced by the hub. An author cannot sign the review of their own change. A `team_owner` cannot read another member's private conversations or credentials.
- Federation is the model: hubs pair explicitly, and every peer message is signed and replay-protected (§7.45.9). A shared hub is not part of the first slice; it remains a later deployment option with its own tenancy review.
- An invited person joins through a **local account on their own hub**, paired to the team. A hosted account on a peer hub is not supported in the first slice. Both answers close the two questions Appendix D left open.
- Private data stays unreadable even by `team_owner`.

## Consequences

- The v1 seam is used: every object already carries `workspace_id`, and the repository layer is scoped.
- v1 does not configure teams at setup and does not show team surfaces.
- The change is additive. Phase 13 starts only after 1.0; the two questions Appendix D left open are now answered above.
- The audit record for a cross-user call names both the requesting user and the paying user.

## Alternatives considered

- **Shared hub with pooled keys.** Rejected: one key pays for all, and the operator can read the traffic.
- **Team-owned credentials with per-member access.** Rejected: it still lets one person consume another person's budget without a bound approval.
- **Email-based collaboration outside the product.** Rejected: it loses the approval, evidence, and audit trail.
- **A hosted account on a peer hub for an invitee.** Not in the first slice: the invitee's own hub is the identity boundary, and a hosted account needs the federation revocation and key-publication path to exist first.

## References

- [7.45 Teams and cross-user collaboration (Version 2)](../plan/implementation-plan.md#745-teams-and-cross-user-collaboration-version-2)
- [13. Teams and cross-user collaboration (Phase 13)](../plan/implementation-plan.md#phase-13-teams-and-cross-user-collaboration-version-2-after-10)
- [Features: teams v2](../features/teams-v2.md)
