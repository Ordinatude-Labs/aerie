# Architecture decision records

Status: draft.

Parent: [docs/README.md](../README.md).

An ADR records one decision, its context, and its consequences. A decision that changes later gets a new ADR that supersedes the old one. The old ADR stays in the repository.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-single-owner-deployment.md) | Single-owner deployment for version 1 | draft |
| [0002](0002-outbound-websocket-transport.md) | Outbound WebSocket transport | draft |
| [0003](0003-project-scoped-provider-keys.md) | Project-scoped provider keys and ordered binding | draft |
| [0004](0004-per-action-approval-grants.md) | Per-action approval grants | draft |
| [0005](0005-federated-teams-v2.md) | Federated teams for version 2 | draft, Version 2 |
| [0006](0006-shared-core-and-store-crates.md) | Shared core and storage crates | draft |
| [0007](0007-envelope-encryption-and-key-classes.md) | Envelope encryption with per-class data keys | draft |
| [0008](0008-passkey-and-recovery-unlock.md) | Passkey and recovery unlock for the master key | draft |
| [0009](0009-high-entropy-secrets-use-sha-256.md) | A high-entropy secret is hashed with SHA-256, a password with Argon2id | draft |
| [0010](0010-agent-authentication-and-session-identity.md) | Agent authentication in a header, one session per machine | draft |
| [0011](0011-enrolment-reclaim-and-machine-status.md) | A failed enrolment is reclaimed, and a machine starts pending | draft |
| [0012](0012-only-the-hub-holds-the-approval-key.md) | Only the hub holds the approval signing key | accepted |
| [0013](0013-a-passthrough-request-goes-to-the-configured-provider.md) | A pass-through request goes to the configured provider | accepted |
| [0014](0014-postgres-and-two-hub-failover.md) | Postgres, two hubs, and a failover that is a lease | accepted |
| [0015](0015-desktop-container.md) | The desktop container | accepted |
| [0016](0016-secret-provider-interface.md) | Secret providers are one interface with several backends | accepted |
| [0017](0017-notification-transports.md) | Notification transports and what they may carry | accepted |
| [0018](0018-persistence-approval-by-hash.md) | An approved persistence change is a single-use approval bound to the hash | accepted |
| [0019](0019-model-providers-and-grants.md) | A model provider is a per-user record, and sharing is a grant | draft |
| [0020](0020-capture-confirmation.md) | A capture is confirmed at the machine, per act, and `--yes` is a person saying so | accepted |
| [0021](0021-provider-setup-token.md) | Adding a provider from the interface needs a token issued at the hub's terminal | accepted |
| [0022](0022-first-run-setup.md) | A hub with no owner prints a one-time token, and a page takes the rest | accepted |
| [0023](0023-no-peer-actions.md) | A peer may act on nothing in 1.0, and the refusal names each operation | accepted |
| [0024](0024-desktop-app-out-of-scope.md) | The desktop app is out of scope for this version because no host here can build one | accepted |
| [0026](0026-keepass-write.md) | A KeePass write is an explicit command, and a concurrent write is refused | accepted; the write is not implemented |
| [0027](0027-freebsd-is-not-a-supported-platform.md) | FreeBSD is not a supported platform in this version | accepted |
| [0028](0028-phase-7-track-dropped.md) | The Phase 7 optional track is dropped for this version | accepted |
| [0029](0029-mobile-track-dropped.md) | The mobile track is dropped for this version because no host here can build a client | accepted |
| [0030](0030-native-desktop-app.md) | The desktop application is in scope, and it is native Rust without a webview | accepted |
| [0031](0031-mobile-clients-are-unverified.md) | The mobile clients exist as code and build configuration, and no artefact has been produced or run | accepted; configured, not executed |
| [0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md) | A loopback peer is the owner on the chat route | superseded by 0069 |
| [0033](0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md) | The master key lives in the platform store when one can hold it | accepted |
| [0034](0034-a-desktop-notification-is-a-row-the-window-reads.md) | A desktop notification is a row the window reads | accepted; supersedes the `desktop` refusal in ADR 0017 |
| [0035](0035-the-content-of-a-protected-file-is-read-where-the-file-is.md) | The content of a protected file is read where the file is, and never sent | accepted |
| [0036](0036-the-router-picks-the-cheapest-capable-model.md) | The router picks the cheapest capable model, and an unpriced model is never the cheapest | accepted |
| [0037](0037-the-window-changes-the-installations-provider.md) | The window changes the installation's provider, and the change is a loopback write | accepted |
| [0038](0038-a-model-chosen-in-the-window-travels-in-a-header.md) | A model chosen in the window travels in a header, and a bot's instructions travel as a system turn | accepted |
| [0039](0039-a-team-lives-on-its-own-tailnet.md) | A team lives on its own tailnet, and a peer is named and never addressed | accepted; the "one tailnet per team" half is superseded by 0040 |
| [0040](0040-the-network-is-configured-in-the-window.md) | The network is configured in the window, and a team is isolated by a tag | accepted; the tag half is superseded by 0041 |
| [0041](0041-a-person-s-tailnet-a-team-s-tailnet-and-a-share-between-them.md) | A person's tailnet, a team's tailnet, and a share between them | accepted |
| [0042](0042-the-installations-provider-is-a-stored-choice.md) | The installation's provider is a stored choice, and a base URL has one shape | accepted |
| [0044](0044-the-assistant-acts-through-gated-tools.md) | The assistant acts through gated tools, and a privilege is granted once, for a session, or always | accepted |
| [0045](0045-the-assistant-works-in-its-own-container.md) | The assistant works in its own container, and the host is a privilege | accepted |
| [0046](0046-one-mark-and-a-colour-per-bot.md) | One mark, and a colour per bot | accepted |
| [0047](0047-phase-7-is-resumed.md) | The Phase 7 track is resumed | accepted |
| [0048](0048-one-dependency-is-pinned-to-a-revision.md) | One dependency is pinned to a git revision, to ship a patched SQLite | accepted |
| [0049](0049-the-slint-licence-is-royalty-free.md) | The Slint licence this tree relies on is the Royalty-free 2.0 licence | accepted |
| [0050](0050-a-federated-provider-call-is-forwarded-to-the-paying-hub.md) | A federated provider call is forwarded by the paying hub, under a grant token | draft, Version 2 |
| [0051](0051-a-shared-memory-entry-travels-to-a-paired-hub.md) | A shared memory entry travels to a paired hub, and nothing else does | draft, Version 2 |
| [0052](0052-a-plugin-tool-is-a-tool-and-every-call-is-carded.md) | A plugin tool is a tool, and every call is carded | draft, Version 2 |
| [0053](0053-a-supervisor-assigns-it-never-approves.md) | A squad supervisor assigns work, and it never approves | accepted, built in §7.49.320 |
| [0054](0054-a-budget-narrows-and-a-pool-does-not-grant.md) | A budget narrows, a squad pool does not grant, and a tool allowlist can only narrow | accepted |
| [0055](0055-workspace-history-is-bounded-and-a-stale-write-merges-line-by-line.md) | Workspace history is bounded, and a stale write merges line by line | accepted |
| [0056](0056-a-lab-restore-moves-a-recorded-baseline-pointer.md) | A lab "restore" moves a recorded baseline pointer and restores nothing | accepted |
| [0057](0057-supervisor-mediated-routing-is-a-hub-side-relay.md) | Supervisor-mediated routing is a hub-side relay with provenance | accepted; amended by 0060 |
| [0058](0058-the-native-slint-desktop-is-the-primary-client.md) | The native Slint desktop is the primary client, and the Vue app is a labelled preview | accepted; the preview label is not yet drawn |
| [0059](0059-a-capability-grant-that-widens-is-not-built.md) | A capability grant that widens a bot is not built | accepted; a deliberate absence |
| [0060](0060-a-supervisor-chooses-a-relay-target-through-one-gated-tool.md) | A supervisor chooses a relay target through one gated tool | accepted; amends 0057 |
| [0061](0061-a-response-uses-a-real-json-schema-validator.md) | A connector response and a subtask output use a real JSON Schema validator | draft |
| [0062](0062-account-to-project-mapping.md) | An account is mapped to a project by an operator, and a mapping is data, not authority | draft |
| [0063](0063-a-subtask-that-needs-a-secret-runs-as-a-job.md) | A subtask that needs a secret runs as a job on the agent | accepted; narrows 7.49.310 for the secret case |
| [0064](0064-the-transport-set-is-wider-than-rest.md) | The transport set is wider than REST, and each transport keeps the same gate | accepted; amends 0047 |
| [0065](0065-unattended-work-is-opt-in-and-never-recursive.md) | An agent manages unattended work only when a person opted it in, and never from inside a run | accepted; amends 0044 |
| [0066](0066-a-provider-reads-the-reasoning-effort-in-its-own-shape.md) | A provider reads the reasoning effort in its own request shape | draft; built in §7.49.347 |
| [0067](0067-a-model-s-reasoning-level-is-clamped-from-data.md) | A model's reasoning level is clamped from data in the provider | draft; built in §7.49.348 |
| [0068](0068-a-conflicting-line-merges-by-character.md) | A conflicting line merges by character when the edits do not overlap | accepted |
| [0069](0069-the-window-that-started-this-hub-is-the-owner.md) | The window that started this hub is the owner | accepted; supersedes 0032, amends 0037 |
| [0070](0070-moving-a-provider-to-another-host-needs-its-key-again.md) | Moving a provider to another host needs its key again | accepted; amends 0037 |
| [0071](0071-wing-mark-and-helmet-bot-icon.md) | A folded wing for Aerie, and an Exanimus helmet for each bot | accepted, supersedes the one-artwork rule of 0046 |

## Format

Each record has these sections: title, status, parent, context, decision, consequences, alternatives considered, and references.

## Adding a record

1. Copy the nearest record.
2. Use the next free number.
3. Set `Status: draft`.
4. Link the record from this table and from the affected documents.
