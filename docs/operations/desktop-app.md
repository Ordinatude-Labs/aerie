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

## The window

Three columns around a conversation, and nothing to navigate to:

| Where | What it is for |
|---|---|
| Left, **Bots** | The personas. A conversation is held with one, so this is the navigation; the box at the foot of the column adds one |
| Middle, the **conversation** | Always there. Chat is not a page: it is the thing the window is for. A message sent while a reply is running waits in the hub's queue, and the line under the composer says how many and what the conversation costs in context tokens, red at 90 % of the model's window |
| Right, **Files** and **Secrets** | The selected bot's. Files is the data directory and what is in it, with sizes, read from this machine. Secrets is every secret that bot may reach, each labelled with the vault it lives in |
| Top left, **☰** | Settings: the provider and its key, the installation's name and address, the master key's method, **Security**, and **Teams** |
| Footer | Status, as a line: the hub's address, whether it has an owner, where the key lives, and where the data directory is |

The right column and the bot column fold away below 720 logical pixels; the bot list becomes a picker
in the top bar, and the panels are on the settings page (ADR 0031).

## The composer

One box, because a message is often more than one line and often has a document behind it.

- **Enter sends, Shift+Enter is a new line.** The box scrolls rather than growing, so the transcript
  keeps its height.
- **`+` attaches files**, through the desktop portal's own dialog. A chip shows each one with its
  size, and `×` takes it back. Text files only, at most 8 per message and 64 KiB each: a larger file
  is refused with a sentence rather than read in part, because a truncated document that looks whole
  is worse than a refusal.
- **The picker chooses the model.** Index 0 is *Auto*, which asks the router for the cheapest capable
  model. A name asks for that model on this message only; the grants, the residency requirement, and
  the budget still decide, so a name is a request and not a way around a rule.
- A session with no desktop portal cannot open a dialog, so the `+` is disabled and a path can be
  typed instead.

Attachments go with the message they were attached to and not the next one. Each file is folded into
that message between `<<<FILE name>>>` markers, and the transcript shows the prompt with a line naming
the files rather than their contents.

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

1. Open **Settings** with ☰. The list shows every provider this installation stores: whether it is enabled,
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

## Bots

A bot is a name, a model, and the instructions it answers under. An empty model means the router
chooses. It is a row in the hub, so the window and the command line see the same list:

```bash
aerie-hub bot list
aerie-hub bot add Reviewer --model big-model --instructions "Be terse."
aerie-hub bot update Reviewer --instructions "Be brief and concrete."
aerie-hub bot rename Reviewer Critic
aerie-hub bot enable Critic --enabled false
```

The first read creates the installation's own assistant, `Aerie`, so a fresh installation has
something to talk to. Each bot keeps its own conversation in the window: switching to look at another
persona does not send the first one's turns to the second.

## Accounts, and how an account is named

An account is a **GUID with a label on it**, and the label is what the window shows.

| What | Where it comes from |
|---|---|
| The identity | `users.id`, a UUIDv4, made when the account is created. Every membership, grant, and audit row names this, never a name |
| The label | `users.username`, chosen once and unique across the installation: letters, digits, `.`, `-`, `_` |
| The password | Hashed at creation; the hub never stores or prints it |

Accounts are created at the hub's terminal — `aerie-hub store init --owner <name> --password-stdin`
for the owner, and `aerie-hub user add <name> --password-stdin` for anybody else. There is no
self-service sign-up and no login page, because every window at present hosts its own hub
(ADR 0030); a username is therefore a local label and not a claim about who somebody is.

**Joining a team does not use the name.** Two people who have never seen each other's account name
still join one team:

1. A member selects the team in **Settings** and presses **Invite with a link**. The hub prints a
   token — 32 random bytes, shown **once**, stored only as its SHA-256 — and the window displays it.
2. The link is sent to the person however they like: chat, mail, a carrier pigeon.
3. They paste it into **Join a team** in their own window and press **Join**. They join as the account
   that window is signed in as; there is no "join as somebody else".

The token lives a week by default (the store allows an hour to a fortnight), works **once**, and can
be taken back with `×` on the pending invitation before anybody uses it. A page that lists
invitations never carries a token: it holds a hash, and the value was shown in the window that made
it.

Why a link and not a name: typing a name at a distance is a spelling test, and a form that answers
"no such account" is a way to enumerate the people on a hub. A token is the identity being handed
over, which is what an invitation is.

### Reaching each other: a tailnet per team

A team is partly about who can reach whom, and across machines that is a network question. The answer
is **Tailscale**, with one tailnet per team and one per person (ADR 0039).

```bash
aerie-hub tailnet set --scope team --id lab --dns-name lab-team.ts.net --tailnet lab-team
aerie-hub tailnet set --scope user --id owner --dns-name ryan.ts.net
aerie-hub tailnet list
```

With a team's network recorded, an invitation does both jobs: **Invite with a link** returns the join
token *and* a Tailscale auth key — single use, pre-authorised, tagged `tag:aerie-member`, expiring
with the invitation. The window shows both, each once. The member runs
`tailscale up --auth-key=<the key>` (or pastes it into the Tailscale app) and is on the team's
network; their machine is then reachable by its MagicDNS name.

Minting needs a credential for that tailnet:

```bash
export AERIE_TAILSCALE_API_KEY=tskey-api-…      # an API key or an OAuth client secret
export AERIE_TAILSCALE_TAILNET=lab-team         # only when it differs from the DNS name
```

A hub without one **refuses** the invitation with a sentence naming the variable, rather than handing
out a link that leaves the person unable to reach anybody. A team with no tailnet recorded is a team
of one machine's accounts: the invitation carries the token and no key.

**A peer is named, never addressed.** `aerie-hub peer pair` accepts `https://name[:port]` and refuses
an address literal — a tailnet address changes under a re-imaged machine, a MagicDNS name does not —
and when the team has a tailnet the name must be inside its suffix.

### What is not built: an account as a key

The identity above is a GUID the hub assigns, not a public key the person holds. That is enough for
one installation and it is not enough for two, which is why a peer — another *installation* — is
already paired by an Ed25519 public key (`aerie-hub peer pair`), and why the team above has a
`peers` list. Giving a **person** a key pair, so a team could be joined by presenting a public key
rather than holding a bearer token, is a decision with its own ADR: it changes what a login is, where
a private key lives (the window, a TPM, a passkey), and how a lost key is replaced. It is recorded in
the plan and not built.

## Teams

Teams are managed in **Settings**, because a team is who shares a vault and whose work is reviewed by
whom — a thing a person changes while looking at the program, not a command they leave it to run.

- **Create team** names one. The account you are signed in as becomes its first member and its owner,
  and the slug a reference uses is derived from the name (`Lab Crew` becomes `lab-crew`).
- Select a team to see **its members**. `Add member` takes an account name that already exists; `×`
  removes that person.
- A removal is a status and not a deleted row: the bindings that name a membership survive, and the
  team's reads stop counting the person.

An **invitation is still `aerie-hub team invite`** at the hub's terminal, because an invitation is an
email and a window has no mail configuration in reach. The count of outstanding invitations is shown
on the team, and `aerie-hub team revoke` takes one back.

## Vaults

A secret lives in one of three vaults, because a secret has three kinds of owner:

| Vault | Holds |
|---|---|
| `bot` | What one persona was told. Reached when that bot is the one being asked |
| `team` | What a group shares: a signing key, a vendor account. Reached by the bots of the people who are active members of that team |
| `hub` | The installation's. Any bot may be asked to use it |

```bash
printf '%s' "$KEY" | aerie-hub vault put --scope hub deploy-key --description "the staging key"
aerie-hub vault list --scope hub
aerie-hub vault reachable Aerie
aerie-hub vault share --scope bot --id <bot-id> deploy-key --to team --to-id <team-id>
aerie-hub vault remove --scope hub deploy-key
```

The value is read from standard input and sealed with this installation's master key before the row is
written; it is never an argument, never printed, and never returned by the window. **A share moves the
entry and keeps its sealed value**, so a promoted secret does not exist twice with two values that
drift, and it refuses to overwrite a name the destination already holds.

**What is not built.** A bot cannot yet read a value back to a person in a chat: the one place a value
is opened is the injector, which hands it to a program on a pipe, because a value in a reply is a
value in a transcript, a log, and a model's context. Conversational retrieval needs the tool loop and
is tracked in the plan.

## What the window does not do

- No login, no remote hub, and no edge mode: every window hosts its own hub, so two machines are two
  installations.
- No approvals. The security panel shows a command waiting for a person; the decision is
  `aerie-hub approve` or `deny` at a terminal, because a click is not a signature (ADR 0032).
- No secret provider setup from the window. That is
  `aerie-hub secret add --kind <kind> <name>`, and the vault panel says which command to run when a
  list is empty.
- No editing a bot's instructions in the window yet. `aerie-hub bot update` is the way; settings
  shows the provider and not the persona.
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
