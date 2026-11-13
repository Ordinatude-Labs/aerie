# Aerie

Aerie runs agent work on your own machines and coordinates them from one place.

- One owner, many machines. Version 1 is a single-owner install.
- Agents connect outbound to a hub. No machine needs an inbound port.
- Any OpenAI-compatible provider. You enter the base URL and the API key at setup. There is no default vendor.
- The hub also exposes an OpenAI-compatible API, so other tools can use the fleet as a provider.
- Destructive actions need a per-action human approval. The model cannot approve its own work.

Aerie is pre-release. The design is complete and the build is in progress.

## Status

| Area | State |
|---|---|
| Design | Complete, `Status: draft` |
| Toolchain | Pinned to Rust `1.99.1` in `rust-toolchain.toml`; bump deliberately |
| Code | In progress: Phases 0, 1, 2, 4, 6, 8, 9, and 10 complete; Phases 3, 5, and 12 partly built; see [phases.md](docs/plan/phases.md) |
| Release 1.0 | Phases 0 to 12; Phases 7 and 11 are optional tracks |
| Teams | Version 2 (Phase 13): schema, roles and bindings, and invitations are built; the interface, provider grants, reviews, and federation are not |

## Run the desktop application

The product is a native Rust window that starts its own hub on loopback (ADR 0030). There is no
service to install and no command to run after the first one.

```
cargo build -p aerie-desktop
./target/debug/aerie-desktop
```

Linux needs the X11 client libraries and the font stack, and nothing else: `libx11`, `libxcb`,
`fontconfig`, and `freetype`. There is no GTK, WebKit, GL, or EGL in the dependency list, which is
what makes the build cheap and the packaged artefacts small. The session bus is used for the
platform credential store, notifications, and the tray, so `libdbus-1` and the closure it brings are
in the packages. The three Linux packages are built by `installer/desktop/build.sh`, which writes
`SHA256SUMS` and signs it when `AERIE_RELEASE_KEY` is set.

What the window does today, and what it does not. It is three columns around a conversation: the
bots on the left, the conversation always in the middle, the selected bot's files and secrets on the
right, settings behind the menu at the top left, and status as the footer line.

| Where | State |
|---|---|
| Bots (left) | Works. The personas a conversation is held with: a name, a model, and the instructions it answers under. An empty model lets the router choose. The first read creates the installation's own assistant. `aerie-hub bot add\|list\|update\|rename\|enable` |
| Conversation (middle) | Works, and always shown. A message sent while a reply is running waits in the hub's queue; the composer reads **Enter to send, Shift+Enter for a new line**, attaches text files through the desktop portal (`+`, at most 8, 64 KiB each), offers the models the installation stores with *Auto* first, and shows the context count and queue depth |
| Files (right) | Works, read only. The data directory and what is in it — the database, the master key, the logs — with sizes. Read from the machine, because that is where the files are |
| Secrets (right) | Works, read only. Every secret the selected bot may reach, labelled with its vault: its own, a team's, or the installation's. `aerie-hub vault put\|list\|reachable\|share\|remove`. No value is ever returned: a value goes to a program on a pipe, not to a model or a page |
| Settings (☰) | Works. The model provider with its base URL, models, key, and switch — the one **in use** is filled in when the window opens, saving a provider chooses it for the installation, and a base URL pasted as `…/v1/chat/completions` is stored as `…/v1` (ADR 0042); the installation's name and address; which method holds the master key; **Security**; and **Teams**, where a team is created, its members added and removed, and its
outstanding invitations counted. A provider save is a loopback write (ADR 0037), takes effect on the next message, and an empty key field keeps the stored key |
| Status (footer) | Works. The hub's address, whether it has an owner, where the key lives, and where the data directory is. The first-run wizard is on the settings page, and a hub with no owner opens there |
| Tray and notifications | Works on Linux. The tray carries the installation's name and quits the program; notifications say when a hub takes the lease, when the fleet is held, when a machine is waiting for a secret, and when a command is waiting for your approval |
| Login, remote hub, edge mode | Not built. Today every window hosts its own hub, so two machines have two installations |
| First run | Works. A seven-screen **modal wizard**: name, owner, how you work, models (or none), network, team, summary. Every optional step can be skipped and says so afterwards; the models step can continue without a provider in one click. A hub with no owner cannot be used without it, so Escape does not dismiss it |
| Network | Works, point to point with nothing hosted by us (ADR 0041): you bring your own Tailscale network for your own devices, each team has one of its own, and a member reaches the team because its node is shared with their Tailscale account — a device is on one tailnet at a time. Settings configures the sealed credential, records a team's node, shares it with a member, and draws a join code as text **and** as a QR for a phone camera. Tailscale has no API that creates a human tailnet, so the network itself is made in your own console |
| Teams across machines | Works, and tried against a real tailnet (§7.49.248). A team names one node on its own network and the node is **shared** with each member's Tailscale account, so their machines reach it without leaving their own network; an invitation carries the membership and no key. A peer is paired by MagicDNS name; an address literal is refused |
| Reading a secret back in a chat | Not built. A value is opened only by the injector, because a value in a reply is a value in a transcript, a log, and a model's context |

Editing the provider from the window is the answer to the mistake people actually make: a key pasted
wrong, or rotated, or a vendor that moved its base URL. Before this the only way back was a terminal,
which is the reason the first-run page exists at all. The write is loopback-only and the credential
is sealed before the row is written, so a page that could show a key does not exist.
| Tray and notifications | Works on Linux. The tray carries the installation's name and quits the program; notifications say when a hub takes the lease, when the fleet is held, when a stored provider needs a restart, when a machine is waiting for a secret, and when a command is waiting for your approval; a rule with a `desktop` channel also reaches the window. A session with no tray host or no notification daemon is a normal session |
| Bots, per-bot models, profile default | Not built. A bot is a hub row, and that table does not exist yet |
| Login, remote hub, edge mode | Not built. Today every window hosts its own hub, so two machines have two installations |

The desktop keeps its data in `~/.local/share/aerie`: `hub.db`, and the master key. The key is
created once and never replaced — a missing key beside sealed credentials is a refusal, because a new
key cannot open them (row 245).

Where the key lives depends on the machine, and the status line says which: the platform credential
store when the session has a Secret Service (or the Keychain, or Credential Manager) and the probe
writes and reads a value, and otherwise `master.key` at `0600` ([ADR 0033](docs/decisions/0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md)).
There is no fallback between them at unlock time: an installation whose key is in the store and whose
store cannot be read refuses, rather than inventing a key that opens nothing.

## Read the plan

- [docs/README.md](docs/README.md): documentation index and reading order.
- [docs/plan/implementation-plan.md](docs/plan/implementation-plan.md): the full design.
- [docs/plan/phases.md](docs/plan/phases.md): phase order and dependencies.

## Intended stack

- Hub and agent: Rust, one Cargo workspace, shared protocol and policy crates.
- UI: Vue 3, Vuetify, xterm.js. Web first, wrapped with Tauri 2 for desktop.
- Storage: SQLite with a migration system and an audit hash chain.
- Transport: outbound WebSocket Secure over Tailscale or direct LAN mutual TLS.

## Security

Read [SECURITY.md](SECURITY.md) before you report a problem. Do not open a public issue for a vulnerability.

## License

Apache-2.0. See [LICENSE](LICENSE).
