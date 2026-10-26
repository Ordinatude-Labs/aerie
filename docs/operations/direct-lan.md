# Direct LAN

Status: implemented for the hub and the session. The hub serves TLS 1.3 with a
required client certificate, holds a private CA, issues and renews per-agent
certificates, and refuses a peer outside `--allowed-subnet` before the handshake.
The agent writes a renewed certificate at `0600`.

This document says what direct LAN mode must do, and what a reader may and may
not assume today.

Parent: [docs/README.md](../README.md).

## Design source

- [7.25 Direct LAN connections with mutual TLS](../plan/implementation-plan.md#725-direct-lan-connections-with-mutual-tls)

## What exists today

| Piece | State |
| --- | --- |
| Loopback WebSocket for the agent | Built. `aerie-hub serve` binds `127.0.0.1` and refuses a remote plaintext bind. |
| Tailscale HTTPS in front of loopback | Planned by the installer; the tailnet on the development host has no certificate, so it has not run. |
| TLS listener in the hub | Built: `serve --tls-cert --tls-key --client-ca`. |
| Private CA, server certificate, per-agent client certificates | Built: `aerie-hub pki show`, `pki issue`, `pki renew`. |
| Certificate renewal over the authenticated channel | Built: `CertRenew`, answered only for an active machine. |
| Subnet allowlist | Built: `--allowed-subnet`, checked before the TLS handshake. Firewall rules stay the operator's. |

## What the mode must do

- Encrypt every connection and authenticate both ends: the agent verifies the
  hub, and the hub verifies the agent's certificate, not only its secret.
- Keep the CA key on the hub, encrypted with the master key, and never send it to
  an agent.
- Give the server certificate a SAN for the LAN address, the DNS name, and the
  tailnet name, and verify the SAN that the agent dialled.
- Give each agent a client certificate bound to its machine identifier, valid for
  30 days and renewable for 90 at a time.
- Renew a certificate whose agent was offline past expiry, if and only if the
  agent signs the renewal with the machine secret and that secret is not revoked.
- Refuse a plaintext fallback. A connection that cannot be encrypted does not
  happen.
- Treat transport as transport. Policy, capabilities, and approvals are identical
  on every transport: an encrypted connection is not an authorisation.

## Until it lands

Use Tailscale, or keep the hub and the agent on one host. Do not bridge the
loopback listener onto a LAN interface with a proxy: the connection would be
encrypted by something other than Aerie, the hub would see no client identity,
and the design above would be silently replaced by a weaker one.
