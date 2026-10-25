# 0001: Single-owner deployment for version 1

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

The first user runs several machines and wants one agent fleet for personal and work use. A multi-tenant design adds account recovery, tenant isolation, invite abuse, and cross-user billing to the first release. Those are large risks that do not serve the first user.

## Decision

Version 1 is a single-owner installation.

- One owner account is created at setup. It has a strong password and optional TOTP or WebAuthn step-up.
- One default workspace row exists. Every object carries a `workspace_id` as a seam for later multi-user work.
- There are no invites, no shared tenants, and no cross-user visibility.
- Bots are not people. A bot never has independent human rights or an independent signing key.

## Consequences

- The schema keeps `workspace_id` from the first migration. A later migration does not have to rewrite every table.
- Authorization checks still run on every request, even with one owner. The checks are the seam for Version 2.
- Teams are specified separately in §7.45 and delivered by Phase 13.

## Alternatives considered

- **Multi-tenant from the start.** Rejected: it delays the fleet controls that are the point of the product and it enlarges the attack surface before the safety model is proven.
- **One owner with no workspace column.** Rejected: the later migration cost is high and easy to get wrong.

## References

- [1. Problem, deployment model](../plan/implementation-plan.md#deployment-model)
- [0005: Federated teams (Version 2)](0005-federated-teams-v2.md)
