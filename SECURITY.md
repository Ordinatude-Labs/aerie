# Security policy

Status: draft.

## Supported versions

Aerie is pre-release. No version is supported for production use yet.

## Report a vulnerability

Do not open a public issue. Use GitHub private vulnerability reporting on this repository, or contact the maintainers directly.

Include:

- The affected component and version.
- The steps to reproduce.
- The impact you believe it has.
- Any suggested fix.

You get an acknowledgement within 3 business days. A fix and a disclosure date follow.

## Design rules that a report can rely on

These are intended guarantees. A break in any of them is a vulnerability:

- No destructive action runs without a human approval bound to that exact action.
- The model, an agent, an API key, and an MCP server cannot approve an action.
- A provider key never reaches an agent process or a model prompt.
- A secret value goes only to the child process that needs it.
- A job has no network access unless a scoped allowlist grants it.
- The hub binds to loopback by default. There is no plaintext remote listen mode.
- An unsigned or unverified package is not installed.
- Every privileged action writes an audit record in the hash chain.

## Out of scope

- A user who gives an agent full local control outside Aerie.
- A compromised host with root access.
- A provider that ignores its own stated data handling.

## Documents

- [Threat model](docs/security/threat-model.md)
- [Capabilities](docs/security/capabilities.md)
- [Approvals](docs/security/approvals.md)
