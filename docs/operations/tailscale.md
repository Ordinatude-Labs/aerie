# Tailscale

Status: draft.

The installer guides the Tailscale setup and verifies the result. It checks HTTPS, MagicDNS, and the absence of Funnel. This document includes the ACL example.

Parent: [docs/README.md](../README.md).

## Design source

- [7.9 Guided installer and Tailscale onboarding](../plan/implementation-plan.md#79-guided-installer-and-tailscale-onboarding)
- [Appendix A: Tailscale ACL example](../plan/implementation-plan.md#appendix-a-tailscale-acl-example)

## Teams and people

One tailnet for the organisation, and one tag per team inside it (ADR 0040). The window configures the
credential; the command line can too, for a server:

```bash
aerie-hub tailnet set --scope team --id <team> --dns-name <suffix>.ts.net --tailnet <tailnet-id>
aerie-hub tailnet set --scope user --id <account> --dns-name <name>.ts.net
aerie-hub tailnet show --scope team --id <team>
```

A team's tag is provisioned when the team is created, and the policy fragment that isolates it is
generated from the tag — `aerie-store`'s `tailnet::policy_fragment`, shown in the Teams panel.

`AERIE_TAILSCALE_API_KEY` is the credential that may mint; `AERIE_TAILSCALE_TAILNET` names the tailnet
when the API knows it by something other than the DNS suffix. The key an invitation carries is single
use, pre-authorised, tagged `tag:aerie-member`, and expires with the invitation. It is shown once and
never stored; `tailnet_keys` records Tailscale's identifier, the tag, and the expiry.

A peer is paired by `https://<magic-dns-name>` and an Ed25519 key. An address literal is refused: a
tailnet address belongs to a machine that may be replaced, and a name is what Tailscale keeps pointing
at the right one.

## Open items

- The ACL example is in the plan's Appendix A. A tag-scoped policy (`tag:aerie-hub`,
  `tag:aerie-agent`, `tag:aerie-member`) is what the operator applies; this hub does not write it.
- Nothing here creates a tailnet or an OAuth client: those are the organisation's, made in the
  Tailscale admin console, and the credential is handed to the hub through the environment.
