# 0039: A team lives on its own tailnet, and a peer is named and never addressed

Status: accepted; the "one tailnet per team" half is superseded by
[0040](0040-the-network-is-configured-in-the-window.md), which keeps the per-person network and the
named-never-addressed rule and separates teams inside one tailnet by tag.

Parent: [docs/README.md](../README.md).

## Context

A team is partly about who may do what and partly about who can reach whom. The permission half is
built: teams, members, roles, and a vault with three scopes. The reachability half is not. Two
machines that have never met need a network, and the design already chose Tailscale for it —
`--mode tailscale` in the installer, `tailscale serve` to publish a hub, a doctor that checks
MagicDNS and refuses a Funnel mapping, and peers paired by **Ed25519 public keys**.

What was never decided is the shape: one tailnet for everybody, a tailnet per machine, or something
else; how a new member gets onto it; and what a peer's `endpoint` is allowed to be. Those three
questions decide whether the product works the day somebody joins a team from another city, so they
are answered here rather than discovered in a deployment.

## Decision

**One tailnet per team, and one per person.**

- A team's tailnet is where that team's members' installations reach each other. One per team,
  because a team is the unit of shared work: a network that mixed two teams would let one team's
  machines talk to the other's, and the permission model would then be the only thing between them —
  a second line of defence that does not exist.
- A person's own tailnet is where their devices reach each other: a laptop and a workstation, the
  same person, nobody else. It is not the team's, and a person in three teams is on four networks.

`tailnets` records `(scope, scope_id, dns_name, tailnet)` with one row per scope, and
`aerie-hub tailnet set|show|list|remove` writes and reads it. The record is a **name and a suffix**,
not a network: creating the network is Tailscale's, and this hub's part is to know which one a team is
on and to hand a member a key for it.

**The auth key is minted at invite time.** Joining a team and joining its network are one act from the
member's side, so one action issues both: the invitation carries the link and, when the team has a
tailnet, a **single-use, pre-authorised** key with `tag:aerie-member`, expiring with the invitation.
The key is shown once; `tailnet_keys` records Tailscale's identifier, the tag, and the expiry, and
never the key. The credential that may mint keys is `AERIE_TAILSCALE_API_KEY` — an API key or an OAuth
client secret for that tailnet — because it belongs to the network's owner and not to this store. A
hub without one **refuses** an invitation to a team whose network it cannot join, with a sentence
naming the variable; it does not hand out a link that leaves the person unable to reach anybody.

An invitation is therefore two things a person sends: **the token** (who you are to this hub) and
**the key** (how your machine joins the team's network). Both are single use and both are shown once.

**A peer is named, never addressed.** `peer pair` requires `https://` and a hostname, and refuses an
address literal — `100.64.0.7`, `fd7a:…`. The one exception is the rule every transport here makes:
plaintext to a **loopback** address is allowed, because that is this machine and a name has nothing
to keep pointing at. A tailnet address belongs to a machine that may be
re-imaged, and the name is what Tailscale keeps pointing at the right machine; a peer paired by
address is a peer that silently stops answering one day and nobody knows why. When the team has a
tailnet, the name must also be **inside its suffix**: `hub.lab.ts.net` for `lab.ts.net`, and
`hub.lab.ts.net.evil` is not.

## Consequences

- The network boundary and the permission boundary agree, which is the point: a machine outside the
  team's tailnet cannot open a socket to it, and one inside it still needs a grant.
- A team of one machine's accounts needs no tailnet, and `tailnet` is absent from the invitation. The
  feature degrades in the honest direction: no network, no key, no refusal.
- A person is on their own tailnet as well as each team's, so a device joins more than one network.
  That is a real cost — two `tailscale up` runs, or a tailnet with several — and it is the price of
  the boundary, not an oversight.
- Minting is synchronous with the invitation, so a Tailscale outage is an invitation that fails with
  Tailscale's own sentence rather than a link that half works.
- A key Tailscale has minted cannot be revoked by this hub: `tailnet_keys` is a record, not a
  revocation. The authority is the tailnet's, and the expiry is what bounds the damage.

## Alternatives considered

- **One tailnet for the installation.** Simplest, and it makes every team's machines reachable to
  every other team's: the permission model becomes the only boundary. Rejected for that reason.
- **A tailnet per machine.** Every join is a new network and a person has one per device; the
  identity that a team needs ("the machines of this team") does not exist in the design. Rejected.
- **Minting the key when the invitation is accepted.** It moves the failure to the member's machine,
  where the person cannot fix it and the inviter cannot see it. Rejected.
- **Storing the auth key in the hub so it can be shown again.** A key that can be re-read is a key
  that keeps working after the person who needed it has joined; show-once is the property that makes
  a leaked chat log survivable.
- **Letting a peer be an address.** It works on the day it is set up, and fails on the day the
  machine is replaced, with no signal but a timeout.

## References

- [docs/operations/tailscale.md](../operations/tailscale.md): the installer's tailnet setup.
- [0013](0013-a-passthrough-request-goes-to-the-configured-provider.md) and
  [0038](0038-a-model-chosen-in-the-window-travels-in-a-header.md): the other rules about what may
  reach what.
