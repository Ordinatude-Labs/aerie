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

What the window does today, and what it does not. It is a sidebar of seven surfaces, and Chat opens
first, because that is what the product is for.

| Surface | State |
|---|---|
| Chat | Works. A composer and a transcript; the whole conversation goes to the hub and the reply is drawn beside the prompt. No key is needed, because a loopback peer is the owner on the chat route (ADR 0032). A message sent while a reply is running waits in the hub's queue, the button reads **Steer**, and the line under the composer counts what is waiting and what the conversation costs in context tokens |
| Files | Works, read only. The data directory and what is in it — the database, the master key, the logs — with sizes. Read from the machine, because that is where the files are |
| Secrets | Works, read only. The secret providers a machine may ask, their last health check, and the requests waiting for a person. Reads `/window/secrets`, which is loopback only and accepts no write |
| Settings | Works. The model provider with its base URL, models, key, and switch; the installation's name; the hub address; and which method holds this installation's key. A save is a loopback write (ADR 0037), takes effect on the next message, and an empty key field keeps the stored key. The key is never shown: the surface says whether one is stored |
| Status | Works. The first run, in the window, and it is also where the hub lands when it has no owner yet: name, owner, password, model base URL, API key, and the models that endpoint serves. `Fetch models` asks `GET <base>/models`. The hub mints the token the route demands and the window never shows it |
| Security | Works, read only. Counts, holds, the provider in use, the commands waiting for your approval, and the protected files whose content changed (with a summary, never the lines) |
| Teams | Works, read only. Teams, their members, and the invitations nobody has accepted |
| Tray and notifications | Works on Linux. The tray carries the installation's name and quits the program; notifications say when a hub takes the lease, when the fleet is held, when a machine is waiting for a secret, and when a command is waiting for your approval; a rule with a `desktop` channel also reaches the window. A session with no tray host or no notification daemon is a normal session |
| Bots, per-bot models, profile default | Not built. A bot is a hub row, and that table does not exist yet |
| Login, remote hub, edge mode | Not built. Today every window hosts its own hub, so two machines have two installations |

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
