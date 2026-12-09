# Plugins and MCP

Status: built for the signed plugin manifest, the handshake, the catalogue, and a carded call.
Some transports and the secret-delivery bridge are named as not built below.

A plugin declares its permissions in a signed manifest. An MCP server that a plugin starts declares
its tools in the handshake. This page says what the host does with those declarations, and what it
does not pretend to do.

Parent: [docs/README.md](../README.md). Decision:
[ADR 0052](../decisions/0052-a-plugin-tool-is-a-tool-and-every-call-is-carded.md).

## Design source

- [7.19 Use-case neutrality and domain packs](../plan/implementation-plan.md#719-use-case-neutrality-and-domain-packs)
- [7.20 Plugins and MCP extensibility](../plan/implementation-plan.md#720-plugins-and-mcp-extensibility)

## What a plugin is

A plugin is a signed manifest (`aerie_mcp::manifest::Manifest`). The install path verifies the
content hash and the Ed25519 signature over the canonical JSON of every field except `hash`,
`signature`, and `key_id`, and records the manifest with the plugin row. An install writes the
declared `network_hosts`, `file_roots`, `secret_names`, and `artifact_types` as permission rows; it
grants nothing else and assigns no bot.

`plugin handshake` starts the plugin from the stored manifest, lists its tools, and records them
under `mcp__<plugin>__<tool>`. A URL entry point is an HTTP MCP server reached only through the
manifest's declared network hosts. Any other entry point is a bare program started as a child with
the manifest's declared file roots and an empty environment. A quarantined or uninstalled plugin
keeps its history but contributes no tool.

## A plugin tool is a tool

The assistant's catalogue is read on every turn. The built-in tools come first, and then every tool
of every plugin row that is `installed` and enabled, whose stored manifest verifies, is an
`mcp_server`, and declares the `mcp_server` capability. A tool the handshake did not record is not
offered. A quarantine therefore takes effect without a restart, and `plugin tools` and the
assistant read the same rows.

Every plugin tool is risk class **R2**, even a tool whose plugin calls itself read-only. The card
names the plugin, its publisher, whether that publisher was verified at install, the tool, the
arguments, and the manifest's permissions as the plugin's claims rather than as a reason the call
may run. The gate action covers the plugin row, the tool name, and the canonical JSON of the
arguments, so a grant for one call does not authorise another with different arguments.

The host makes one call per approval and never retries on a timeout or a transport failure, because
it cannot know whether the server acted. A failure is returned to the model with the server's
sentence. A plugin tool cannot approve, grant a privilege, change a role, spawn a bot, or write
memory the caller could not write; its answer is untrusted text.

`routine::READ_TOOLS` remains the five built-ins. A read-only routine never reaches a plugin. A
routine that declares a write runs the ordinary catalogue and may reach a plugin tool through the
ordinary card.

## What is not built

- **Secret delivery into a plugin.** A manifest's `secret_names` are recorded as permission rows,
  and the guide does not pretend more. This build passes no secret value to a plugin process and
  accepts none as a tool argument. A plugin that needs a credential has no bridge yet; the lease
  broker is the only intended route, and wiring it is a later step.
- **A plugin tool from a non-MCP plugin.** A `connector`, `secret_provider`, `role_pack`,
  `sandbox_rule_pack`, or `ui_panel` manifest contributes no tool. Its own surface, if any, is
  elsewhere; this build does not turn one into an MCP server.
- **MCP event streams and sessions.** The HTTP transport is one request per connection and requires
  a JSON response. A server that answers with `text/event-stream` is refused with a sentence naming
  the transport. There is no server-to-client notification stream.
- **Non-HTTP connector adapters.** Email (SMTP/IMAP), a SIEM (syslog), and read-only SQL are not
  expressible as a signed connector-adapter manifest; `Transport` has one value, `rest`, and a
  manifest naming another is refused. They are not stubbed. The existing outbound mail path remains
  a separate, reviewed flow, not a connector, and no database driver is added.
- **A capability bridge for a plugin.** Installing a plugin still grants no capability beyond the
  recorded permissions. There is no way for a manifest to name a role, a credential, a policy
  override, or an assignment.

## Evidence

Hub (`crates/hub/src/plugin_tools.rs` and `crates/hub/src/tools.rs`):
`a_plugin_tool_is_offered_only_while_its_plugin_is_installed`,
`a_plugin_without_the_mcp_capability_is_neither_offered_nor_called`,
`an_approved_plugin_call_reaches_the_server_once_and_a_different_call_needs_a_card`.

Policy (`crates/policy/src/tools.rs`):
`a_plugin_tool_is_always_r2_even_when_it_claims_to_read`.

Store (`crates/store/src/connector_adapters.rs`):
`an_unknown_transport_is_refused`.
