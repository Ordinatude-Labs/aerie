# The desktop application

Status: implemented.

The product is a native Rust window that starts its own hub on loopback (ADR 0030). There is no
service to install and no second command. This page is what a person does with it, and what the
window can and cannot change. The visual review and the open usability work are in the
[desktop usability review](../quality/desktop-usability-review.md).

## Compact windows and decisions

**Activity** opens the selected bot's context. Below 840 logical pixels, use **Back to chat**
to return from the full-width panel. **Open bot thread** opens Messages at any width.
Project suggestions show the destination before you switch. **Remember a preference**
requires a second confirmation. Account mismatches never offer persistent approval.

## Interrupted activity updates

If a Hub View poll fails, the live strip warns that information may be stale.
Each affected source keeps its last successful result until the next successful poll.
An empty result from a successful poll clears the corresponding list.

## Starting it

```bash
cargo build -p aerie-desktop
./target/debug/aerie-desktop
```

Linux needs `libx11`, `libxcb`, `fontconfig`, and `freetype`; there is no GTK, WebKit, GL, or EGL in
the dependency list. The session bus is used for the platform credential store, notifications, and
the tray. On Windows the same command builds `target\debug\aerie-desktop.exe`, which starts its own
hub and shows the first-run window; the embedded admin channel and job execution remain Unix-only,
as [the Windows installer note](windows-installer.md) says. The packaged builds are produced by
`installer/desktop/build.sh`, which writes `SHA256SUMS` and signs it when `AERIE_RELEASE_KEY` is set.

On macOS, `cargo build --release -p aerie-desktop -p aerie-agent` builds the same binary. It was
verified on `Ryans-Mac-mini.local` (macOS 27.3.1, arm64) on 2026-12-21: the release binary opened
one onscreen window at 1180x800 and started the embedded hub API and admin socket. The file dialog
uses the native macOS dialog; tray and desktop notifications are not wired on macOS yet. The
master key uses the Keychain when the login keychain is available and falls back to `master.key`
when it is not — a synthetic `HOME` with no `Library/Keychains` reproduces the file fallback.
`installer/macos/build-app.sh` packages the window as `Aerie.app` and a drag-to-Applications
`.dmg`; see [macOS package](macos-package.md#the-desktop-application-bundle). On 2026-12-21 that
script produced an ad-hoc-signed arm64 `Aerie.app` (with its `Aerie.icns`) and a verified 29 MB
`aerie-desktop-0.0.0.dmg`; a smoke launch from a throwaway `HOME` opened the 1180x800 window and
its embedded hub. The bundle is not Developer ID signed or notarised.

The window keeps its data in `~/.local/share/aerie`. Nothing is written beside the binary, and no
path has to be chosen before the first run.

## The window

Three columns around a conversation, and nothing to navigate to:

| Where | What it is for |
|---|---|
| Left, **Bots** | The personas. A conversation is held with one, so this is the navigation; the box at the foot of the column adds one |
| Middle, the **conversation** | Always there. Chat is not a page: it is the thing the window is for. A message sent while a reply is running waits in the window for that conversation, and the line under the composer says how many and what the conversation costs in context tokens, red at 90 % of the model's window |
| Right, **Context** | The selected bot's context in five tabs: **Overview** (its computer and run, plus any squad, board, workspace, or routine surfaces), **Files**, **Secrets**, **Messages**, and **Subtasks**. Each tab carries a count when it has one. Files is the data directory and what is in it, with sizes, read from this machine. Secrets is every secret that bot may reach, each labelled with the vault it lives in. Subtasks is the open conversation's typed delegation tree, nested by depth, with each child's model, tokens, cost, and a redacted input/answer summary |
| Top left, **☰** | Settings, with a left navigation: **Providers**, **Models**, **Work**, **Network**, **Teams**, **Security**, **Budgets and permissions**, **Management**, and **Advanced** |
| Footer | Status, as a line: the hub's address, whether it has an owner, where the key lives, and where the data directory is |

The right column and the bot column fold away below 720 logical pixels; the bot list becomes a picker
in the top bar, and the panels are on the settings page (ADR 0031).

Settings is the whole body while it is open: a left navigation chooses one section, only that section
is drawn, and the content column is capped at 780 logical pixels with the section name above the
scroll and **Back to chat** always available. On a phone the navigation becomes a picker above the
same content. **Budgets and permissions** holds a bot selector with its daily token cap, monthly
micro-unit cap, project allowlist, and tool allowlist, a squad selector with the squad's pool, and
the current spend beside each. Zero means no cap and an empty list means every project or every tool
the bot was offered; that sentence sits under the controls rather than in a manual. The tool picker
lists the catalogue's own names, so a person adds a tool the hub actually offers instead of guessing
at a spelling. Every save is a window write to `GET/POST /window/limits` (loopback plus the per-launch secret), and the page redraws from
the board the store returns. **Management** holds two independent options, both off by default: the
**Manager dashboard**, with the cost overlay that follows it, and the **Live broadcast**. The manager
is the installation's owner in v1, turning either on is audited, and turning the broadcast off revokes
the TV token. They are drawn from the hub's state and are shown disabled, with one line saying why,
until the management route is wired.

## Find earlier work

Recent conversations lists chats across bots. Select a row to open it with its original bot.
Search checks the current transcript and pages through the owner’s stored messages and titles.
Use **Previous** and **Next** for more results. Select a message to focus its turn.
The window loads the latest 200 messages. Older matches show an excerpt in the results.
If the bot is unavailable, the window leaves the current conversation open.

## Commands and attachments

Press **Ctrl+K** (**Command+K** on macOS) in chat or settings. Search by action or bot name.
Use the arrow keys and Enter to choose a command, or Escape to close the list.
Drop a text file onto chat or select it with the picker. Select its name to preview the
first 600 characters. Previewing a file does not send it.

## Compare answers

**Retry** saves a separate conversation for the alternative. Open the original in Recent
to compare the answers. **Edit in branch** copies the preceding turns and puts the selected
question into the new draft. Reattach files before sending an edited question.
**Branch** on a reply continues from that answer. The copy includes stored conversation
text only. It does not execute past tools or transfer approvals. If the saved message count
differs from the loaded transcript, Aerie refuses to guess which turns to copy.

## Quick entry

Select **Quick entry** in Commands to compose in the active chat. On Windows and macOS,
Settings → Work → Window also offers two optional global shortcuts. Both start off.
The compact window shares your current draft. Escape hides it. Send returns to the full
application for responses and approvals. If the bot, model, files or project change,
check the main conversation before sending. Quick entry does not capture the clipboard.

## Activity

Open Activity from Recent or Commands to see pending decisions and the 50 most recent runs.
The list puts failed and blocked runs first. Review returns to the decision cards in chat.
Open a recorded run to inspect its trace. During a live turn, stop it or wait before replay.
A connection warning means the last known readings may be out of date.

## Share a screenshot

Capture an area with the operating system (Windows+Shift+S on Windows, Control+Shift+Command+4
on macOS). In Commands, select **Paste image**. Aerie reads the clipboard only on that action.
Select the attachment to inspect the preview, then select an explicit vision model before sending.
Each message accepts one PNG up to 512 KiB after encoding, 9 megapixels and 4096 pixels per side.
The hub request limit still applies to the whole conversation. Image turns use provider chat
without the text-only tool loop. The transcript keeps the file name, not image bytes.

## The composer

Each conversation keeps its draft and files while the window stays open. Queue a follow-up
with Enter or **Queue**. The window keeps the text, selected model and attachment contents
together. A reply can start the next message in that conversation if you are still there.
If you switch away, return and select **Resume**. A failure or Stop pauses the queue.
Use the arrows to inspect waiting messages. Browsing pauses dispatch. **Edit** moves
the selected item into an empty composer. **Remove** drops that item. Return to the
first item to **Resume** in order.
Queued messages and drafts are local to this window. Closing it discards unsent work.

One box, because a message is often more than one line and often has a document behind it.

- **Enter sends, Shift+Enter is a new line.** The box grows with the message. Expand it to review longer prompts.
  In a narrow window expand the editor to show the latency picker.
- **`+` attaches files**, through the desktop portal's own dialog. A chip shows each one with its
  size, and `×` takes it back. Text files only, at most 8 per message and 64 KiB each: a larger file
  is refused with a sentence rather than read in part, because a truncated document that looks whole
  is worse than a refusal.
- **The picker chooses the model.** Index 0 is *Auto*, which asks the router for the cheapest capable
  model. A name asks for that model on this message only; the grants, the residency requirement, and
  the budget still decide, so a name is a request and not a way around a rule.
- **The latency control sits beside the model picker.** *Any speed* clears the ceiling; *Fast only*,
  *Fast or standard*, and *Up to slow* save the installation's `max_latency` requirement through
  `POST /providers/requirement`. A model with no recorded class counts as `standard`, so *Fast only*
  excludes an unrecorded model; every routed call applies the ceiling before price.
- **The permission control says “Ask before tools” or “Allow all tools”**, and it stays in the
  composer so a mode that removes the question never removes the evidence. Attach, permission, and
  send are at least 44 logical pixels on touch and carry accessible labels.
- A session with no desktop portal cannot open a dialog, so the `+` is disabled and a path can be
  typed instead.

Attachments go with the message they were attached to and not the next one. Each file is folded into
that message between `<<<FILE name>>>` markers, and the transcript shows the prompt with a line naming
the files rather than their contents.

## Conversations and history

A bot can hold more than one conversation. The chat header names the one that is open and has two
actions: **History** lists the stored conversations with the selected bot (subject, message count,
and how long ago it was updated), and **+ New** starts an empty one for the same bot. Choosing a row
from the list loads its messages into the transcript. Neither action deletes a turn: the old
conversation stays stored under its own identifier, and the window keeps its in-memory transcript
under that identifier as well, so two conversations cannot share a reply.

Every finished user/assistant exchange is appended to the stored conversation. A turn that the hub
refused is not stored as an answer. Tool calls are drawn in the transcript but are not messages in
the store; reopening a conversation shows what was said, and the tool rows from the live run are
gone. A conversation belongs to one bot by its title prefix, so the history list is the selected
bot's list and not every persona's mixed together.

On a fresh window the newest stored conversation for the selected bot is loaded automatically, which
is what makes yesterday's conversation reachable without a click. The store is SQLite in the
installation's data directory; no conversation leaves the machine.

## The first run: a wizard

When Solo is available, select **Quick setup on this computer** to enter your account,
choose a provider or continue offline, and check the summary. This sets Solo and skips
the network and team. Edit those choices in the summary to return to guided setup.
No owner is created until you select **Finish setup**.


A hub with no owner opens a **modal wizard** over the window, with seven guided screens (ADR 0040). It is a
modal and not a page because there is nothing behind it yet: no owner, no provider, no conversation.

| Step | What it asks | Skippable |
|---|---|---|
| 1 | The installation's name | No |
| 2 | The owner account name (no password: the platform key store holds the installation key) | No |
| 3 | How you work — Solo, Small team, Release squad, or Custom | **Yes** |
| 4 | Where models come from — base URL, key, models, with `Fetch models` — **or** no provider at all | **Yes** |
| 5 | The network: a Tailscale credential, a join code, or neither | **Yes** |
| 6 | A team: create one, join with an invite code, or neither | **Yes** |
| 7 | A summary of every answer, including what was skipped | No |

A choice is a radio, not a shade of grey: the selected card carries a check and a blue ring. The
models step names what is missing when the provider is incomplete, and offers **Continue without a
model** beside the fields; skipping is never the only way forward.

**The quick path.** On the network or team step, **Use local defaults** records both optional steps
as "not now" and goes straight to the summary. It is the one action a single-user install on one
machine needs; the name, owner, and model steps keep their own validation, so the summary is still
only reachable when those answers are usable. A hub with no model provider is a real deployment: it
serves the interface and the webhooks, and every model request says it has none.

**Small team is supervised.** Small team creates a Coordinator, an Implementer, and a Verifier, and
names the Coordinator the squad's supervisor. Release squad names a Supervisor with the coordinator
role. The summary says who supervises the chosen squad and whether a budget exists; a fresh
installation has no budget, so it says so and the bots run uncapped until one is set.

**The glossary.** Settings → Work carries a compact **Glossary** card in plain language, and the
full page is [glossary.md](glossary.md).

**Nothing needs the internet.** Every network step can be skipped, and a skipped step is recorded as
"not now" rather than left blank, so Settings says what is missing and how to do it later.

**No step does a remote call on entry.** A call happens only when a person presses a button that names
it — `Fetch models`, `Show me the command`. Escape does not dismiss the wizard and there is no close
button: a dismissal on a fresh install would be a window with no owner and no way back.

Enter advances a step when it is valid; every field is validated before `Next` enables, so a person
learns about an empty account name or a base URL missing its scheme before the hub refuses it. A
refusal from the hub is shown verbatim on the step that caused it, and the wizard stays where it is.

The hub prints a one-time token at startup and the window mints it from the data directory. The
route refuses a `POST` without it, which is what narrows "whoever can open the port" to "whoever is
at this machine" (ADR 0022). The window never shows the token and no step asks for it.

## Changing the model provider, the key, or the URL

This is the thing people come back for: a key pasted wrong, a key rotated, or a vendor that moved its
base URL. Settings is the surface for it.

The wizard and the provider form offer seven presets: **OpenAI**, **NeuralWatt**, **OpenRouter**,
**Nous Portal**, **Ollama**, **vLLM**, and **Custom**. A preset fills the form and writes nothing. You
may change every field before you save. A preset also fills the **Reasoning dialect**: OpenRouter
selects `openrouter`, and the other six select `openai`. The dialect is the shape the provider reads
a routine's reasoning effort in: `openai` writes the top-level `reasoning_effort` key, `openrouter`
writes the `reasoning` object, and `omitted` sends no key for a strict compatible endpoint. **Custom**
accepts any OpenAI-compatible base URL you type, so a service that is not in the list still works.
**vLLM** is the loopback example: it points at `http://127.0.0.1:8000/v1` and needs no key because
the server is on the same machine.

The level itself is clamped to the levels the model supports before the request leaves: the
provider's own model list when it describes them, the shipped catalog for a known OpenAI family
when it does not, and an operator row for a model a person sets. A model that none of them names
keeps the level the caller asked for. The window does not block on a reasoning form in this build;
use `aerie-hub provider reasoning set` for an operator row, and **Settings** shows the rows a
provider holds under its models. [ADR 0067](../decisions/0067-a-model-s-reasoning-level-is-clamped-from-data.md)
records why.

1. Open **Settings** with ☰. The list shows every provider this installation stores: whether it is in
   use or only enabled, its base URL, its models, and whether a key is stored. The one **in use** is
   already in the fields.
2. Click one, or type a new name in the fields.
3. Change the base URL, the model list, the reasoning dialect, or the key. **The key field is empty
   when a provider is selected, and empty means "keep the stored key"** — the hub never sends a key
   back, so the window has none to fill in.
4. **Fetch models** asks the endpoint in the fields which models it serves — through the hub, which
   uses the **stored** key when the key field is empty, so it works without re-typing a credential the
   window cannot read back.
5. **Save provider**.

The save is a window write (`POST /providers`, ADR 0037 and 0069). It is refused unless the caller is
the window that started this hub (loopback plus its per-launch secret). The key is sealed with the
installation's master key before the row is written and is never returned; moving to a different host
requires the key again (ADR 0070).

**Saving a provider is choosing it.** The installation answers with the provider you saved — recorded
under the `provider` settings key and resolved by `aerie_store::providers::active` — so a second
provider no longer sits beside the first and loses to whichever name sorts earlier. Turning a provider
off clears the choice rather than leaving it shadowing the others. An installation that has never
recorded a choice (one set up before ADR 0042) uses the most recently edited enabled provider, then
name order.

**A base URL is stored as a base.** Paste `https://api.example.com/v1/chat/completions` and it is cut
back to `https://api.example.com/v1`, because the hub appends the path itself: a stored URL that
already ends in it asks twice and every message is a 404 that reads like the provider is down
(migration `0105` repairs rows that were stored before this rule).

**Nothing is restarted.** A chat request from the window names `auto`, and the router reads the
provider rows for every request, so the next message uses what was saved. The queue and the
conversation are not lost.

**Turning a provider off** is the `Enabled` switch, not a delete: the row and its sealed key stay, and
the router skips it until it is on again.

A refusal comes back as a sentence and changes nothing. The rules are the first run's: the base URL is
`https`, or `http` to a loopback address; there is at least one model; and a remote endpoint needs a
key. The key check covers the key that would be *left* by the save as well as the one typed, which is
why moving a keyless provider to a remote endpoint is refused rather than stored and failing later.

### The provider key pool

A provider can hold more than one credential. The **Key pool** card on the provider page opens a
**Manage keys** drawer for the provider selected in the form:

- The card says **No pool yet** (requests use the provider key above) or **Pool in use** (the
  provider key above is ignored while a healthy pool key exists), and names the key the router would
  choose next.
- Each key row has a label, a status — **healthy**, **disabled**, **quarantined**, **daily cap**, or
  **monthly cap** — today's calls and tokens, this month's cost, and its caps and rolling request
  rate. **Details** shows the last error, when a quarantine ends, and the per-model split.
- **Add a key** takes a label, the credential, and optional daily token and monthly dollar caps.
  **0** or blank is no cap. The credential is sealed with the installation's master key before the
  row is written and is never returned to the window: there is no reveal or copy action.
- **Test** asks the provider for its model list and falls back to one one-token completion when the
  endpoint has no list route. A 401, 403, or 429 quarantines the key.
- **Disable**, **Enable**, **Pause** (with an optional reason), **Clear** on a quarantined key, and
  **Remove** act on one key. Removing a key keeps its usage history; removing the last key returns
  the provider to its own credential.
- **Save caps** and **Save rate** edit a key in place.

The drawer is window only (`GET`/`POST /providers/keys`, ADR 0069), like the provider form. Every write is
audited as a `provider.key.*` row naming the provider, the key's label or identifier, and the action,
never the value. A non-empty pool whose every key is disabled, quarantined, or over a cap refuses the
call with a sentence; it does not quietly fall back to the provider key above. The full design is in
[the key-pool notes](../features/key-pool.md).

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
aerie-hub bot budget Critic --daily-tokens 200000 --monthly-cost-micros 5000000
aerie-hub bot scope Critic --project Work --project Personal
```

A **budget** is a cap on what the bot may spend: tokens in one UTC day and millionths of a dollar
in one UTC month. Zero means no cap, and the turn that crosses a cap is the last one — the next turn
is refused before the model is asked, with the cap and the spend in the sentence. A **scope** narrows
the bot to the projects it may work on. No `--project` clears the scope, which allows every project;
a narrowed bot refuses a turn attributed to another project, or to none at all. Both are written
from the command line or from **Settings → Budgets and permissions**, and audited as
`bot.budget_changed` and `bot.scope_changed`. The same section shows what the bot has spent today and
this month, and each write redraws from the board the store returned rather than from the form.

The **squad pool** is the budget the supervisor holds and allocates from:

```
aerie-hub bot squad-budget Team --daily-tokens 800000 --monthly-cost-micros 20000000
aerie-hub bot tools Critic --tool read_messages --tool board_list
```

The pool is checked across every bot in the squad, so per-bot budgets are allocations underneath it
and cannot add up past it. `bot tools` is a narrowing allowlist: no `--tool` means every tool the bot
already had, and a listed set refuses any other tool before the executor or the gate sees it. Neither
ever grants more than the bot already had; a role still grants nothing. The squad cap and the tool
list are also in **Settings → Budgets and permissions**. The whole route is window only (ADR 0069), the read is
a `limits.read` audit row, and each change is audited as `squad.budget_changed` or
`bot.tools_changed`.

The first read creates the installation's own assistant, `Aerie`, so a fresh installation has
something to talk to. Each bot keeps its own conversation in the window: switching to look at another
persona does not send the first one's turns to the second.

## Accounts, and how an account is named

An account is a **GUID with a label on it**, and the label is what the window shows.

| What | Where it comes from |
|---|---|
| The identity | `users.id`, a UUIDv4, made when the account is created. Every membership, grant, and audit row names this, never a name |
| The label | `users.username`, chosen once and unique across the installation: letters, digits, `.`, `-`, `_` |
| The password | Hashed at creation for terminal-created accounts; the desktop first run creates its owner without one, and the hub never prints a password |

The desktop wizard creates the first owner from the account name alone: there is no password field,
and the stored account cannot authenticate with a password. The installation's key is held by the
platform key store (ADR 0033), and there is no password-login route.

Accounts can also be created at the hub's terminal — `aerie-hub store init --owner <name>
--password-stdin` for the owner, and `aerie-hub user add <name> --password-stdin` for anybody else.
There is no self-service sign-up and no login page, because every window at present hosts its own
hub (ADR 0030); a username is therefore a local label and not a claim about who somebody is. The
account and API-key boundary for the CLI and remote clients is unchanged.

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

### Reaching each other

A team is partly about who can reach whom, and across machines that is a network question. The answer
is **Tailscale**, and there are two networks rather than one (ADR 0041): **yours**, which your own
devices share, and **one per team**, which that team's machines share. Aerie hosts nothing; the only
party in the middle is your own Tailscale account.

**Reaching a team is a share, not a join.** Tailscale gives a device exactly one tailnet at a time, so
a member's laptop cannot join the team's network without leaving your own — and leaving it would cut
off your other clients. Instead the team names **one node** as its way in, and that node is **shared**
with each member's Tailscale account. Once they accept, every machine on their network reaches it by
its fully-qualified name. Five members, five shares; a share is per person because Tailscale's device
invite names a person.

**Configure your own network in Settings.** The Network section takes the credential and the tailnet's
DNS name. The secret is sealed with the installation's master key and never comes back; the section
then says which network this machine is on and what its name is.

**The name is generated, and so is the suffix.** At setup the hub picks a label — `aerie-3f9a` — and
keeps it: the hostname is ours to choose, and `<label>.<suffix>` is the MagicDNS name once a suffix is
configured. The suffix is **read off your own machines** when you leave the field empty, because no
Tailscale endpoint returns it on its own. Before that the label is shown alone and the panel says the network is not configured
rather than inventing a name.

**A team records its node, by picking it.** Press **Find my machines** in Settings → Network: the hub
asks Tailscale for the machines on your own network and lists them in **Team network**, each with its
platform and its fully-qualified name. `Use` beside one records it as this team's node, identifier and
name together. The manual fields stay for a machine the credential cannot see. A team with no node is a
team on one machine — shared vault, shared work, no network — and the panel says so.

**Share it with a member.** `Share` makes the device invite with the sealed credential. Put a member's
Tailscale account (an email) in the field and Tailscale emails them; leave it **empty** and you get a
link instead and nobody is emailed — which is the better default here, because you already have a way to
send somebody a link and there is no address to mistype. Either way the link is shown **once**: send it
to that person, they accept it in their own Tailscale account, and their machines reach the team from
then on. Settings lists the shares and whether they were accepted; a share with no address reads
"a link you sent". Sharing needs a credential that may create device invites for a device its own
tailnet owns.

**Tried against a real tailnet.** The whole path — credential, team node, join code, share — was run
against a personal tailnet, which is how the hex-encoded `Basic` header, the refused tag, and the
missing default tailnet were found (§7.49.248). Nothing of that test is left behind: the key and the
invite were deleted, and the tailnet holds only its owner's own credential.

**A shared node is quarantined.** It is receive-only on the other side until that person's policy allows
the traffic, and it answers by name and never by address — which is why a peer that carries a raw
address is refused.

**Join codes, and the QR.** `Make a join code` in Settings mints a Tailscale auth key for the network
this hub is on: single use, pre-authorised, untagged (a tag the tailnet has not declared is refused),
expiring after seven days, and shown **once** as text and as a QR. A phone's camera can read the QR — the Tailscale app cannot scan one to
join, because it makes its own for login — and the desktop runs the line printed beside it:

```bash
tailscale up --auth-key=<the code>
```

An **invitation** to a team carries no key (ADR 0041): it is the membership, and what it says about the
network is where the team answers.

**The hub never joins a machine for you.** That is the one thing it cannot do: `tailscale up` is on
the machine, and a window that ran it would be changing the host's networking (ADR 0030).

**The tailnets themselves are Tailscale's.** Create them and the credential in your own Tailscale admin
console; Tailscale has no API that creates a human tailnet. `AERIE_TAILSCALE_API_KEY` still works as an
override for a server deployment.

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
- [ADR 0069](../decisions/0069-the-window-that-started-this-hub-is-the-owner.md): why the window
  needs no key (the per-launch window secret supersedes ADR 0032).
- [ADR 0033](../decisions/0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md):
  where the key lives.
- [ADR 0037](../decisions/0037-the-window-changes-the-installations-provider.md): why Settings may
  write.
