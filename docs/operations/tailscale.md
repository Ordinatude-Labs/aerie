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

A team's node is recorded once, in the Teams panel, by whoever set the team up. **Find my machines** in
Settings lists the machines on the credential's own tailnet, and `Use` beside one of them records it —
identifier and MagicDNS name together. Where the credential cannot list the machine (a different
network, an unreachable API) the two fields are still there to type. `tailnet_team_nodes` holds one row
per team.

**The suffix is read off a machine.** No endpoint returns the tailnet's DNS name on its own; every
device's `name` is fully-qualified, so discovery derives the suffix from those names. `configure` does
the same when the field is left empty, which is also the only place a credential is checked — a suffix
you type is accepted unchecked, so press **Find my machines** if a key might be wrong.

A **share** is Tailscale's device invite: `POST /api/v2/device/{id}/device-invites`. With a recipient
**email** Tailscale emails them the invite; with **no email** the invite is only returned and nobody is
emailed, which is the better default for a self-hosted install — you send the link yourself, and there
is no address to mistype. Either way the person accepts it in their own account. From then on every machine on their network reaches the shared
node by its fully-qualified name. The invite link is shown once; `tailnet_shares` records the account (empty for a link) and whether it
was accepted. Sharing needs a credential that may create device invites for a device its own tailnet
owns; an API key (`tskey-api-…`, sent as `Basic`) is known to work, and an OAuth client is untested here.

A shared node is **quarantined** on the receiving side: receive-only until that person's policy allows
the traffic, reachable by name and never by address. That is why `require_magic_dns` refuses an address
literal.

`AERIE_TAILSCALE_API_KEY` is the credential that may mint or share; `AERIE_TAILSCALE_TAILNET` names the
tailnet when the API knows it by something other than the DNS suffix. A join code is single use,
pre-authorised, untagged, and expires after seven days. It is shown once and never stored, and
`tailnet_keys` records Tailscale's identifier and the expiry. An **invitation** carries no key at all
(ADR 0041).

A peer is paired by `https://<magic-dns-name>` and an Ed25519 key. An address literal is refused: a
tailnet address belongs to a machine that may be replaced, and a name is what Tailscale keeps pointing
at the right one.

## Open items

- The ACL example is in the plan's Appendix A. A tag-scoped policy (`tag:aerie-hub`,
  `tag:aerie-agent`, `tag:aerie-member`) is optional: reaching a team across networks is a **node
  share**, and isolation is the network boundary rather than a policy over tags. A tag that the
  tailnet's `tagOwners` does not declare cannot be attached to anything, so this hub asks for none.
- Nothing here creates a tailnet or an OAuth client: those are the person's, made in their own Tailscale
  admin console, and the credential is handed to the hub through the window or the environment.
- `tailnet_tag` and `tailnet::policy_fragment` remain as legacy rows for teams created under ADR 0040.
  Nothing writes them and nothing reads them.
- **A tag must be declared before it can be used.** Asking for `tag:aerie-member` on a tailnet whose
  `tagOwners` has never heard of it is refused with `requested tags … are invalid or not permitted`,
  which is why no join code asks for a tag any more.
- **The tailnet is `-`** when none is named: that is the API's name for the credential's own tailnet,
  and a personal install has exactly one.
