# The desktop application

Status: implemented.

The product is a native Rust window that starts its own hub on loopback (ADR 0030). There is no
service to install and no second command. This page is what a person does with it, and what the
window can and cannot change.

## Starting it

```bash
cargo build -p aerie-desktop
./target/debug/aerie-desktop
```

Linux needs `libx11`, `libxcb`, `fontconfig`, and `freetype`; there is no GTK, WebKit, GL, or EGL in
the dependency list. The session bus is used for the platform credential store, notifications, and
the tray. The packaged builds are produced by `installer/desktop/build.sh`, which writes `SHA256SUMS`
and signs it when `AERIE_RELEASE_KEY` is set.

The window keeps its data in `~/.local/share/aerie`. Nothing is written beside the binary, and no
path has to be chosen before the first run.

## The surfaces

The window is a sidebar of seven surfaces. Chat opens first.

| Surface | What it is for |
|---|---|
| Chat | The conversation. A message sent while a reply is running waits in the hub's queue; the button reads **Steer**. The line under the composer says how many messages wait and what the conversation costs in context tokens, red at 90 % of the model's window |
| Files | The data directory and what is in it, with sizes: `hub.db`, `master.key`, and the logs. Read from the machine |
| Secrets | The secret providers a machine may ask, their last health check, and the requests waiting for a person |
| Settings | The model provider, the installation's name, the hub address, and which method holds the master key |
| Status | The first run, in the window, and where the hub lands when it has no owner |
| Security | Machines, holds, the audit chain, the provider in use, approvals waiting, and protected files whose content changed |
| Teams | Teams, their members, and the invitations nobody has accepted |

Files, Secrets, Security, and Teams are reads. Only Settings writes.

## The first run

A hub with no owner opens on Status, which is the wizard: the installation's name, the owner account
and its password, and the model provider — base URL, API key, and the models it serves. `Fetch
models` asks `GET <base>/models`, so the list is discovered rather than typed.

The hub prints a one-time token at startup and the window mints it from the data directory. The
route refuses a `POST` without it, which is what narrows "whoever can open the port" to "whoever is
at this machine" (ADR 0022). The window never shows the token.

## Changing the model provider, the key, or the URL

This is the thing people come back for: a key pasted wrong, a key rotated, or a vendor that moved its
base URL. Settings is the surface for it.

1. Open **Settings**. The list shows every provider this installation stores: whether it is enabled,
   its base URL, its models, and whether a key is stored.
2. Click one, or type a new name in the fields.
3. Change the base URL, the model list, or the key. **The key field is empty when a provider is
   selected, and empty means "keep the stored key"** — the hub never sends a key back, so the window
   has none to fill in.
4. **Fetch models** asks the endpoint in the fields which models it serves.
5. **Save provider**.

The save is a loopback write (`POST /providers`, ADR 0037). It is refused unless the caller is on the
machine the hub runs on, which is the machine this window is on. The key is sealed with the
installation's master key before the row is written and is never returned.

**Nothing is restarted.** A chat request from the window names `auto`, and the router reads the
provider rows for every request, so the next message uses what was saved. The queue and the
conversation are not lost.

**Turning a provider off** is the `Enabled` switch, not a delete: the row and its sealed key stay, and
the router skips it until it is on again.

A refusal comes back as a sentence and changes nothing. The rules are the first run's: the base URL is
`https`, or `http` to a loopback address; there is at least one model; and a remote endpoint needs a
key. The key check covers the key that would be *left* by the save as well as the one typed, which is
why moving a keyless provider to a remote endpoint is refused rather than stored and failing later.

### If the window cannot reach the hub

The status line at the foot of the window says so, and the hub's address is on Settings. A hub that
is not running is a window that is not running: the two are one process (ADR 0030).

## The master key

Where the key lives depends on the machine, and Settings says which: the platform credential store
when the session has a Secret Service (or the Keychain, or Credential Manager) and the probe writes
and reads a value, and otherwise `master.key` at `0600` (ADR 0033).

There is no fallback at unlock time. An installation whose key is in the store and whose store cannot
be read refuses, rather than making a key that opens nothing — a new key would orphan every sealed
credential this hub holds. A `master.key` copied to another machine does not unlock an installation
whose key is in that other machine's credential store, and the reverse.

## What the window does not do

- No bots, per-bot models, or a profile default. A bot is a hub row, and that table does not exist.
- No login, no remote hub, and no edge mode: every window hosts its own hub, so two machines are two
  installations.
- No approvals. A surface shows a command waiting for a person; the decision is
  `aerie-hub approve` or `deny` at a terminal, because a click is not a signature (ADR 0032).
- No secret provider setup. That is `aerie-hub secret add --kind <kind> <name>`, and the surface says
  so when the list is empty.
- No GUI automation in the test suite. A Slint property is not testable without a display, and driving
  a real window to look at a badge proves nothing a person would accept.

## Where to read next

- [hub.md](../components/hub.md): the routes the window uses, including `/providers`.
- [ADR 0030](../decisions/0030-native-desktop-app.md): why the window is native Rust.
- [ADR 0032](../decisions/0032-a-loopback-peer-is-the-owner-on-the-chat-route.md): why the window
  needs no key.
- [ADR 0033](../decisions/0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md):
  where the key lives.
- [ADR 0037](../decisions/0037-the-window-changes-the-installations-provider.md): why Settings may
  write.
