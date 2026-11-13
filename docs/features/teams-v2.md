# Teams (Version 2)

Status: first slice built. The store has teams, members, seeded roles, role bindings, invitations,
visibility levels, and shared projects. The window can create a team, add and remove members, invite
by link, set the team's network node, and now list roles beside the members, bind a role to a member
on the team scope, and revoke a binding. The role/binding split is the rule: a role grants nothing
until a binding names a member and a scope.

Still to build: per-user provider credentials and grants, access requests and collaboration
approvals, federated hubs, shared-project role bindings in the UI, review workflows, and a team
audit export. The source is §7.45.

Version 2 adds invites, roles, and cross-user collaboration. No user spends tokens on another user's request without a bound approval. A provider grant can allow one model and deny another.

Parent: [docs/README.md](../README.md).

## Design source

- [7.45 Teams and cross-user collaboration (Version 2)](../plan/implementation-plan.md#745-teams-and-cross-user-collaboration-version-2)

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
