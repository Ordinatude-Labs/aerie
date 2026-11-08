# Tailscale

Status: draft.

The installer guides the Tailscale setup and verifies the result. It checks HTTPS, MagicDNS, and the absence of Funnel. This document includes the ACL example.

Parent: [docs/README.md](../README.md).

## Design source

- [7.9 Guided installer and Tailscale onboarding](../plan/implementation-plan.md#79-guided-installer-and-tailscale-onboarding)
- [Appendix A: Tailscale ACL example](../plan/implementation-plan.md#appendix-a-tailscale-acl-example)

## Teams and people

Two kinds of network, and neither is ours (ADR 0041): a person brings their own tailnet for their own
devices, and each team has a network of its own. A member reaches the team because the team's **node**
has been shared with their Tailscale account — not because their machine joined the team's network. A
device is on exactly one tailnet at a time, so joining it to somebody else's would take it off its
owner's.

Nothing here runs a server: the hub is a process on the person's machine, and Tailscale is the only
party in the middle — the person's own account there. The window configures the credential; the
command line can too, for a server:

```bash
aerie-hub tailnet set --scope team --id <team> --dns-name <suffix>.ts.net --tailnet <tailnet-id>
aerie-hub tailnet set --scope user --id <account> --dns-name <name>.ts.net
aerie-hub tailnet show --scope team --id <team>
```

A team's node is recorded once, in the Teams panel, by whoever set the team up: the node identifier and
its MagicDNS name come off their own Tailscale console, because a hub that guessed either would be a hub
naming a machine it cannot see. `tailnet_team_nodes` holds one row per team.

A **share** is Tailscale's device invite, made with an API access token:
`POST /api/v2/device/{id}/device-invites`. It names a recipient **email**, one per person, and the
person accepts it in their own account. From then on every machine on their network reaches the shared
node by its fully-qualified name. The invite link is shown once; `tailnet_shares` records the account
and whether it was accepted. The invite API refuses an OAuth client, which is why the credential for
sharing is a token rather than the OAuth client that mints join codes.

A shared node is **quarantined** on the receiving side: receive-only until that person's policy allows
the traffic, reachable by name and never by address. That is why `require_magic_dns` refuses an address
literal.

`AERIE_TAILSCALE_API_KEY` is the credential that may mint or share; `AERIE_TAILSCALE_TAILNET` names the
tailnet when the API knows it by something other than the DNS suffix. A join code is single use,
pre-authorised, tagged `tag:aerie-member`, and expires with the invitation that carries it — or, from
Settings, after seven days. It is shown once and never stored; `tailnet_keys` records Tailscale's
identifier, the tag, and the expiry. An **invitation** carries no key at all (ADR 0041).

A peer is paired by `https://<magic-dns-name>` and an Ed25519 key. An address literal is refused: a
tailnet address belongs to a machine that may be replaced, and a name is what Tailscale keeps pointing
at the right one.

## Open items

- The ACL example is in the plan's Appendix A. A tag-scoped policy (`tag:aerie-hub`,
  `tag:aerie-agent`, `tag:aerie-member`) is what the operator applies; this hub does not write it.
- Nothing here creates a tailnet or an OAuth client: those are the person's, made in their own Tailscale
  admin console, and the credential is handed to the hub through the window or the environment.
- `tailnet_tag` and `tailnet::policy_fragment` remain as legacy rows for teams created under ADR 0040.
  Nothing writes them and nothing reads them.
