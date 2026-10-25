# 0002: Outbound WebSocket transport

Status: draft.

Parent: [docs/README.md](../README.md).

## Context

Agents run on machines behind home routers, corporate firewalls, and carrier NAT. An inbound listener on each machine needs a port forward, a public name, and a firewall rule. That is fragile and it exposes the machine to the internet.

## Decision

Every agent makes an outbound WebSocket Secure connection to the hub.

- The hub binds to loopback by default. Tailscale Serve terminates TLS on the tailnet.
- No agent opens an inbound port.
- The hub does not need a public address.
- Direct LAN mode replaces Tailscale with mutual TLS, a private CA, and one client certificate per agent. There is no plaintext fallback.

## Consequences

- Enrolment uses a one-time token and a 32-byte machine secret.
- The protocol needs a version handshake, heartbeat, replay protection, and reconnect.
- A hub outage stops new work but leaves local policy and the local kill switch in force.
- The owner must run a hub somewhere reachable: a tailnet host, a LAN host, or a loopback-only host.

## Alternatives considered

- **Inbound listener per agent.** Rejected: firewall work per machine and a public attack surface.
- **Polling over HTTPS.** Rejected: it adds latency to terminal input and streamed output and it complicates ordering.
- **Third-party relay.** Rejected: it puts the owner's command stream in someone else's infrastructure.

## References

- [7.1 Protocol crate](../plan/implementation-plan.md#71-protocol-crate)
- [7.25 Direct LAN connections with mutual TLS](../plan/implementation-plan.md#725-direct-lan-connections-with-mutual-tls)
