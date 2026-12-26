# Teams (Version 2)

Status: first slice built. The store has teams, members, seeded roles, role bindings, invitations,
visibility levels, and shared projects. The window can create a team, add and remove members, invite
by link, set the team's network node, and now list roles beside the members, bind a role to a member
on the team scope, and revoke a binding. The role/binding split is the rule: a role grants nothing
until a binding names a member and a scope. A binding can now be made on the team itself, on one
shared project by name, or on one enrolled machine; the hub resolves the project to its identifier,
so a rename does not move the permission, and the page shows the project's name rather than an id.

The Manage → Team tab now reads the real store: each team card lists its members and status, roles,
scoped bindings, invitations with state, and the range's spend. Per-person spend follows the same
role/binding split: the installation owner, a bound `team_owner` on the team scope, or an active
member with a role carrying `usage.read` bound on that team may read it; everyone else sees the
aggregate range total and no individual spend. Migration 0177 adds `usage.read` to the seeded
`team_owner` role without granting anything until a binding exists. The route is
`GET /window/team?range=1h|24h|7d`, window only (ADR 0069) and behind the management-dashboard switch, and it
never returns an invitation token or hash.

Provider grants have their window surface too: Settings → Teams lists the owner's grants with the
provider, the team or member, the models and purposes, the caps and the days left, and the usage the
next cap check will read; a form makes a grant, and a button revokes one. The route is window-only (ADR 0069) and
the answer carries no credential. The router already asks `grants::permits` before a call and
`grants::charge` after it, and a grant is charged to the paying owner (row 158 in the plan predates
that wiring).

Access requests have their first surface. A member's agent posts a request for a provider (or a
machine, project, or resource) with what is needed and why; the target sees it in Settings → Teams
and answers allow-once, this task, this project, standing, deny, or deny-always. A provider
allowance becomes a bounded provider grant — the permission the router already checks — so a target
is not handing over a key. Standing needs a cap and an expiry, a provider allowance needs a cap, a
deny-always is remembered per requester/kind/scope, and every request and answer is audited and
delivered as a notification. The request row hashes the question, so a federated decision can be
bound to it later.

A chat turn now pauses by itself: when the router refuses because no grant admits the provider, the
hub writes the access request (one open request per provider) and answers the turn in one sentence
naming the owner, with the request in the completion's `aerie.collaboration` block. No provider
call is made. The window watches that request every ten seconds and retries the same question as
soon as it is allowed — the paused answer is replaced by the real one, and if the conversation
moved on or the request is denied or expired, the window says so and does nothing else. The
cross-hub transport for requests is still to come.

Reviews have a window surface: Settings → Teams lists the assignments waiting for this account with
the project, job, role, and deadline, and decides one; an approval cites the hash of the evidence
that was read, asking for changes needs none, and the hub still refuses a reviewer who no longer
holds the role. A review another member holds is theirs to decide on their own hub.

A shared hub, where a member would add their own provider credential under a session other than the
owner's, is the later deployment variant [ADR 0005](../decisions/0005-federated-teams-v2.md) names,
not the federated default this page describes. The federated transport follows
[ADR 0050](../decisions/0050-a-federated-provider-call-is-forwarded-to-the-paying-hub.md): the
paying hub makes the call, a remote grantee and a one-time grant token let the requesting hub ask
for it, and `/federation/provider` is the one peer operation version 1 refused.

The paying half is built: a peer grant mints a one-time token (the hub keeps its hash), and
`/federation/provider` serves one forwarded call under it with the caps charged there. A peer can
ask (`access.request`) and be answered (`access.decision`) over the signed channel, and the
requester seals the returned token with its own master key; `GET /collaboration/peer-requests`
lists what it may present, and a denial or a newer decision revokes an older token. `aerie-hub peer
ask` sends that request for one provider and prints what the peer answered, and `aerie-hub peer
tokens` prints the tokens this hub holds; Settings → Teams has the same ask as a form and lists the
held tokens with their models, purposes, and remaining time. The router now
uses them: when no local route admits an ordinary call, it opens the newest token, presents it to
the peer's `/federation/provider`, and stores the reply and the provider's usage as this
installation's turn. A refused forwarded call falls back to the pause/ask path. On the paying hub,
a provider with a key pool uses a healthy pool key under that key's caps, records the spend against
it, and quarantines a key the provider refuses; only a provider with no pool uses its own credential.

The team page can now write its audit export: **Settings → Teams → Export** fetches
`/window/team-audit?team=…` and writes a JSON file containing only the team's `team.*` and
`project.*` rows that name the team or one of its projects, with the hash chain so a reader can
verify them. Nothing private or unrelated is in the file.

The source is §7.45.

Version 2 adds invites, roles, and cross-user collaboration. No user spends tokens on another user's request without a bound approval. A provider grant can allow one model and deny another.

Parent: [docs/README.md](../README.md).

## Design source

- [7.45 Teams and cross-user collaboration (Version 2)](../plan/implementation-plan.md#745-teams-and-cross-user-collaboration-version-2)

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
