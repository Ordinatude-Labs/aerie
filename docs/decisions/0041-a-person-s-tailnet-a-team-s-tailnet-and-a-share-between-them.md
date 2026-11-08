# 0041: A person's tailnet, a team's tailnet, and a share between them

Status: accepted. Supersedes ADR 0040's "one tailnet for the organisation, one tag per team".

Parent: [docs/README.md](../README.md).

## Context

ADR 0040 put every team's machines on one organisational tailnet and separated them with a tag and a
generated policy fragment. The product owner rejected the shape, not the mechanism:

> This entire process needs to be point to point with no hosted architecture by us. This is an open
> source project that people setup on their own. We shouldn't need a server. The user brings up their
> own tailnet inside the app and then uses that to connect multiple Aerie clients together (multiple
> PCs, mobile, etc). Teams would connect via another tailnet. Every client that is connected to a user
> can then access the team.

That sentence rules out an organisation tailnet that we administer, because there is no organisation:
each installation is somebody's, on their own Tailscale account. And it states the two networks the
product needs — the one a person's devices share, and the one a team's machines share.

A second constraint decides how the two are joined. Tailscale gives a device **exactly one** tailnet
at a time. A machine that is already on its owner's tailnet cannot also be on the team's, so "member
of a team" cannot mean "device joined to the team's network".

## Decision

**A person brings their own tailnet; a team gets one of its own; a member reaches the team because the
team's node is shared with them.**

`tailnets` keeps recording a network per scope: one for the person, one per team. `tailnet_team_nodes`
records the single node a team names as the way in (`node_id`, `dns_name`), and `tailnet_shares`
records that this node has been shared with one Tailscale account (`email`), with the invite's
identifier and when it was accepted.

A share is made by Tailscale, not by us: `POST /api/v2/device/{id}/device-invites` with the team's own
API access token. The person on the other end accepts it in their own Tailscale account, and from then
on **every machine on their network** can reach the team's node by its fully-qualified name. That is
how "every client connected to a user can access the team" is true without a server of ours: the
reach is Tailscale's, and the only thing Aerie stores is which account a node was shared with.

**A share is per person, never per network.** Tailscale's device invite names a recipient account, and
its shared node is visible to that account's machines and to nobody else on either side. So a team of
five makes five shares, and `tailnet_shares` has a row per `(team_id, email)`.

**An invitation carries the team's name, not a key.** ADR 0040 had the invitation mint a Tailscale auth
key so the joiner's machine could join the team's network. Under this record that key would pull the
machine off its owner's own network — the one thing a device cannot do twice. So an invitation is the
team membership only, and what it says about the network is where the team answers
(`node.dns_name`), so the person who accepts knows what they are joining and what must be shared with
them.

**Nothing here needs an Aerie-hosted service.** The hub is a process on the person's own machine. The
credential is a Tailscale API access token the person makes in their own console, sealed with the
installation master key (ADR 0033, ADR 0037). Tailscale is the only party in the middle, and it is the
person's own account there — the same posture as the open-source, self-hosted product this is.

**A team with no node is still a team.** It is a team of one machine's accounts: shared vault, shared
work, no network. The panel says so instead of showing an empty field that looks broken.

## What a live tailnet changed

This record was written from the API reference and then tried against a real tailnet — a personal one,
with six devices on it. Four things changed, and the first is the reason the test was worth running:

- **The credential was sent hex-encoded, not base64.** A `Basic` header is `base64("<key>:")`, and the
  code used the project's hex encoder, so every mint and every share answered `401 API token invalid`.
  Nothing local could have caught it: the request shape was right and the header was the wrong kind of
  encoding. `authorization` is now `Basic` over base64 for an API key (`tskey-api-…`) and `Bearer` for
  any other credential, and the header itself is a test.
- **A tag cannot be asked for.** The key request named `tag:aerie-member`, and Tailscale refused it
  with `requested tags [tag:aerie-member] are invalid or not permitted` — a tag has to be declared in
  the tailnet's `tagOwners` first, and a personal tailnet has never heard of ours. Every join code on a
  fresh install was a refusal. No tag is requested now; since this record isolation is a network
  boundary rather than a policy over tags, so a personal install needs none.
- **`-` is the tailnet.** The API's name for "the tailnet this credential belongs to" is `-`, so a
  hub no longer demands a tailnet identifier a person does not know: an unnamed tailnet is the
  credential's own.
- **A share may be a link with no address.** `email` is optional in the API, and an invite without one
  is returned and *not* emailed — *"anyone with this link can accept the invite"*. That is better for a
  self-hosted install than Tailscale sending mail on the person's behalf, and it makes the share one
  more one-time link like the team invitation. A share with an address still emails, and a team's
  shares are now unique per address with any number of links beside them (`0104`).

- **The suffix and the node are read, not typed.** `GET /api/v2/tailnet/-/devices` returns every
  machine's `name` (its FQDN) and its identifiers, so `configure` derives the DNS suffix from the names
  when the field is left empty, and the Teams panel lists the person's own machines to pick a team's
  node from. No endpoint returns the suffix on its own; reading it off a device is the only way. A
  typed suffix is still accepted unchecked, because an operator on a machine that cannot reach Tailscale
  is a real case — `Find my machines` is the button that checks.

Verified against the tailnet: the credential is accepted; a five-minute key mints; a link-only invite
is created, listed as unaccepted, and deleted; the same path through the hub's own routes mints a code
from the **sealed** credential and records the share. Not verified: an OAuth client token — the
credential used was an API key — and an emailed invite, which would have sent mail from somebody's
account.

## Consequences

- Sharing needs a credential that **may create device invites** for a device its own tailnet owns.
  Whether an OAuth client is one is untested here; the API key that was tried is. A hub that can share
  a node therefore holds a credential at least as powerful as the one that mints keys, and the store
  treats it as a secret at rest.
- A share is a **one-time link** with a Tailscale-imposed expiry (30 days at most). The window shows it
  once, beside the row that records the account it went to, and the hub keeps no copy.
- The shared node is **quarantined** on the receiving side: receive-only until that person's own policy
  allows the traffic, reachable only by its fully-qualified name, never by a short name. A peer that
  carries a raw address is refused (`require_magic_dns`), because a shared node has no route by address.
- **No tag per team, no policy fragment.** Isolation is now a network boundary. `tailnet::policy_fragment`
  and `teams.tailnet_tag` remain in the store as legacy rows for teams created under ADR 0040; nothing
  writes them, and nothing in the window reads them.
- Recording a team's node is a **choice**, not a transcription: the person picks one of their own
  machines from the list discovery returns, and the identifier and the name come with it. Where the
  credential cannot list (another network, an unreachable API) the two fields are still there to type.
  A hub with no credential names no machine, because it can see none.
- The person's own network is the one thing every client shares. Two of their machines that are both
  on it reach each other directly, which is what makes a second PC or a phone a usable Aerie client
  with no further configuration.

## Alternatives considered

- **One organisation tailnet with a tag per team (ADR 0040).** It needs a network somebody administers,
  which for an open-source, self-hosted product means either the person's own account (then the "team"
  boundary is their permission choices, not a network) or ours (a hosted service, which the owner ruled
  out).
- **Join each member's machine to the team's network.** A device is on one tailnet at a time; joining
  means leaving the person's own network, which breaks their other clients.
- **Funnel or subnet routing between the two networks.** Both need a node that sits on both sides, which
  is the same one-network restriction in a different costume, plus a relay a self-hosted install would
  have to run.
- **Our own relay or coordination server (Headscale).** It is the honest way to avoid Tailscale's
  console, and it is a server somebody has to run — exactly the "hosted architecture by us" the owner
  excluded. A later record could offer it as an option for people who already run one.
- **Derive the team's node.** The identifier belongs to Tailscale's API and only the account that owns
  the network can read it, so it is recorded rather than guessed.

## References

- [0033](0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md): where a sealed
  credential lives.
- [0037](0037-the-window-changes-the-installations-provider.md): the pattern a sealed credential
  follows.
- [0039](0039-a-team-lives-on-its-own-tailnet.md): a team lives on its own tailnet, which this record
  keeps and makes usable by sharing a node.
- [0040](0040-the-network-is-configured-in-the-window.md): the window configures the network, and this
  record replaces the tag half.
- Tailscale: [device invites](https://tailscale.com/docs/features/sharing),
  [shared nodes are quarantined](https://tailscale.com/kb/1084/sharing),
  [one tailnet per device](https://tailscale.com/kb/1215/faq).
