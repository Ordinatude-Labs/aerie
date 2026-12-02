# 0052: A plugin tool is a tool, and every call is carded

Status: draft (Version 2, not in release 1.0).

Parent: [docs/README.md](../README.md).

## Context

The plugin system is built: a manifest is hash-checked and, with a key, signature-checked
(`aerie_mcp::manifest::Manifest::open`), an install writes the declared permissions as rows
(`network_host`, `file_root`, `secret_name`, `artifact_type`), `plugin handshake` records the tools
the server lists, and the states are `installed`, `quarantined`, and `uninstalled`. The MCP clients
for stdio and HTTP have `call_tool`.

What is missing is the last step: the assistant's catalogue in `crates/hub/src/tools.rs` never reads
`plugins::tools`, so an installed and handshaken adapter can never be used by a bot. The design calls
adapters "plugins with a declared capability list, a scoped credential, and a signed package"
(§7.15), so this is the step that makes that sentence true.

Two properties bound the answer:

- **The host cannot enforce what an out-of-process server does.** A plugin runs as its own program
  (or its own HTTP service). The manifest's permissions are a declaration a person reads; the hub
  cannot make a `file_root` binding true inside a process it does not own.
- **The gate is the product's one permission answer.** A tool that bypassed it would be a second
  answer, and the manifest hash is not a permission to act.

## Decision

A plugin tool enters the assistant's catalogue only when its plugin row is `installed` and its
handshake recorded it, and every call is a card.

- **Catalogue.** `tools::catalogue` gains the recorded tools of installed plugins, each with the
  server's own schema. A quarantined or uninstalled plugin contributes nothing, and a tool the
  handshake did not record is not offered. The list is read per turn, so a quarantine takes effect
  without a restart.
- **Risk class R2, always.** The card names the plugin, its publisher, whether the publisher was
  known at install, the tool, and the arguments. The manifest's permissions are shown on the card as
  the plugin's claims, never as the reason it may run. A read-only plugin tool is still carded: the
  host cannot see what the server does with a read.
- **The action hash covers the call.** The gate's action is the plugin row identifier, the tool name,
  and the canonical JSON of the arguments. Two calls with different arguments are two actions.
- **One call per approval, no retries.** A plugin call is not repeated on a timeout or a transport
  error, because the host cannot know whether the server acted. The failure is returned to the model
  with the server's sentence.
- **Never offered to a read-only routine.** `routine::READ_TOOLS` stays the five built-ins; a routine
  that declares a write runs the ordinary catalogue and therefore may reach a plugin tool through the
  ordinary card.
- **No new authority for the plugin.** A plugin call cannot approve, grant a privilege, change a
  role, spawn a bot, or write memory the caller could not write. The tool's answer is untrusted text,
  the same rule workspace files follow.
- **Bounded transport.** One call at a time per plugin, the existing HTTP timeout and response cap,
  and the stdio server's lifetime bounded by the call. A secret reaches a plugin only through the
  broker's lease, never as a tool argument.

## Consequences

- The Phase 7 connector adapters are manifests, not core Rust: a GitHub or Jira adapter is a signed
  plugin whose tools appear here.
- A plugin tool is slower to use than a built-in because of the card. That is the intended cost of a
  process the host does not control.
- The install surface already distinguishes a verified publisher; the card repeats that label so a
  person sees it at the moment of approval.
- `plugin tools` and the assistant's catalogue read the same rows, so the two cannot disagree about
  what a plugin offers.

## Alternatives considered

- **Install-time approval of every plugin tool.** Rejected: a tool call is an action, and a person
  approving an install has not seen the arguments of next week's call.
- **Risk class from the declared permissions.** Rejected as the sole rule: the declaration is the
  plugin's claim, and a malicious or buggy server can do anything its process can.
- **Run plugin tools with no card for a verified publisher.** Rejected: a signature says who published
  the code, not what this call will do.

## References

- [7.15 Squads, bots, and the board](../plan/implementation-plan.md)
- [ADR 0023: no peer actions](0023-no-peer-actions.md)
- [ADR 0044: the assistant acts through gated tools](0044-the-assistant-acts-through-gated-tools.md)
