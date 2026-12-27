# User interface

Status: current as of 21 December 2026. This page describes the desktop window as it looks and
behaves. The usability review carries the comparison and the verification record.

Parent: [docs/README.md](../README.md).

## Design source

- [9. UI design](../plan/implementation-plan.md#9-ui-design)
- [7.26 Agent-to-agent messaging and human relay](../plan/implementation-plan.md#726-agent-to-agent-messaging-and-human-relay)
- [Desktop usability review](../quality/desktop-usability-review.md)
- [The desktop application](../operations/desktop-app.md)

## Artifacts

- [Concept, interactive](assets/aerie-concept.html) and
  [as a still](assets/aerie-concept.png)
- [Bot communication: envelope, thread, flow](assets/bot-communication.svg)
- [The reviewed build](assets/aerie-current.png)
- [The empty conversation after this pass](assets/aerie-empty.png)

## The idea

**Calm cockpit, vivid work.** The frame is quiet: ink surfaces, one accent, one conversation. The
work is vivid: bot colours, activity, a live trace, and a human decision that looks different from
everything else.

The window opens with the bot list and conversation. Choose **Activity** to show the third column.

1. **Bots** — the personas, and the filter for the conversation. A bot is a row, not a page.
2. **Conversation** — always present. Chat is not a destination. A thread can be started, returned
   to, and stopped here. A conversation belongs to a bot by default; a project is optional
   attribution, not a gate to chat.
3. **Activity** — what the selected bot or run touches: files, secrets, messages, the live trace.
   Bot-to-bot collaboration is allowed and transparent: **Messages** shows the selected bot's
   threads with their complete stored history, and a transcript row opens its thread. Every message
   names its sender, recipient, role, kind, origin, delivery state, and routing supervisor where one
   exists.

Below 1024 logical pixels the activity panel hides and the bot list becomes a picker in the top bar. The conversation never becomes the narrowest thing on the screen.

## Visual language

| Token | Value | Use |
|---|---|---|
| `bg` | `#0b0e13` | The window |
| `surface` | `#111722` | A panel |
| `raised` | `#151d2a` | A composer, a card |
| `line` | `rgba(255,255,255,.075)` | A border, a divider |
| `text` | `#eef3fb` | Body and headings |
| `muted` | `#a3adbb` | Secondary text (6.5:1 on the panel) |
| `faint` | `#7d8a9c` | Only 12 px or larger; never the only signal |
| `accent` | `#5b9dff` | The action, focus, the current run |
| `human` | `#f5b74e` | A decision that is the person's |
| `success` | `#34d399` | Verified, delivered |
| `danger` | `#fb7185` | Refused, failed |

A bot's body colour is its identity. Use it on the avatar ring, the name, and the bubble's edge —
never as the fill of a whole message, and never as the only difference between two states.

Type: Lato or Inter for the interface, a mono for code and identifiers. Sizes 12 / 13 / 15 / 18 /
24. Body line height 1.45. Uppercase only for overlines, with 0.08–0.14 em tracking. A hint is never
smaller than 12 px, and a hint that carries a state is never colour-only.

Spacing: an 8-point grid, with 4 px for dense rows and 12/16/24 for panels. Radii: 6 px for a chip,
10 px for a card, 16 px for the window.

## Components

### A choice

A wizard choice or a settings option has a title, a sentence, and a radio/check. Selected is a fill,
a 1 px accent border, and a check; hover is a slightly lighter fill. A disabled choice says what
would enable it. There is no selection by background alone.

### A message

A message has a sender, a time, and a body. Human messages are on the right; bot messages are on the
left with the bot's avatar and role. Tool work is a compact line, not a bubble: “3 steps · 1 refused”.
A handoff is a capsule between the two ends, with both names and the task. An approval is a card with
the exact action, the risk class, and the two answers. Rich message text is parsed in Rust into
plain paragraphs, list/quote lines, inset monospaced code blocks with a **Copy** action, standalone
link blocks with **Open** and **Copy link**, and the composer's attachment note as an **Attached**
block. Only `http`, `https`, and `mailto` URLs become link blocks; an unsafe scheme stays readable
text and is never opened. Inline Markdown is reduced to readable text and HTML is never interpreted.
A row with no stored timestamp draws no time. The transcript follows new rows while the person is at
the bottom and stops following when they scroll up; the scroll position jumps to the newest block
when a turn finishes or a conversation opens.

A message bubble has a 12 px radius, one 3 px corner toward the speaker, and a body of 15 px. The
edge is the bot's hue; the fill is the surface. No message fills the whole column.

### The chrome and the icon set

The desktop window uses client-side decoration (`Window.no-frame`) with a `WindowMoveArea` drag
region, a resizable 6 px border, and accessible minimize, maximize/restore, and close controls in
the same top bar as the wing lockup. The wing mark is `crates/desktop/ui/aerie.svg`; each bot row
and the Customize panel draw the Exanimus helmet from `crates/desktop/ui/bot.svg` in that bot's
colour. Mobile hides those controls and keeps the platform frame.
The Slint/Winit path does not add a system title-bar menu or native window snapping; those remain
with the window manager.

Shell and composer controls draw from one shared vector set in `crates/desktop/ui/icons.slint`:
menu, attach, permission shield, send arrow, stop square, close, copy, history, plus,
expand/collapse chevrons, check, and window controls. No control depends on a text glyph, and every
icon control keeps its accessible label and 44 px target.

### The composer

One box holds the message, the attachments, the project, the model, and the permission state. The
send button becomes **Stop** while a run is active. “Ask before tools” is a shield, not the word
“Ask”. The token count and queue depth are one quiet line. Attachment chips wrap, elide long names,
and show a human-readable size (`1.5 KB`, not raw bytes); the transcript draws the same attachment
note as an **Attached** block. Every control is at least 44 px on touch and has an accessible label.

### The context panel

Tabs with counts: **Overview**, **Files**, **Secrets**, **Messages**. Empty is one line and one
action. The computer state is a chip in the top bar. Operational paths, the key method, and the audit
detail live in a status popover or in Settings, not in the footer. **Overview** names the selected
bot's squad and role as words, with the reminder that a role is a label and grants, budgets, and
approvals decide what runs. In **Messages**, a long active thread folds into “N messages between A
and B” with an **Expand** control; expanding shows the complete history and reply composer, and
**Open bot thread** opens the thread expanded after fetching its full stored history from the hub.
The thread header states its full-history line with real message, handoff, and decision counts;
each row names the sender, role where known, origin, delivery state, routing supervisor where one
was used, and time, and a handoff capsule names both ends and the task. Bot-to-bot traffic between
two other bots is readable in full once their thread is selected or opened. An approval card is
still human-owned and names the requesting bot, role, action, and grant scope. The conversation
header has **History** and **New chat**. Choose **Find** to search conversations or open the
outline of your turns. Choose a result to close the search and return to the transcript.
**Export** appears after the first message. It saves the title, bot, role, messages, times and
tool steps as Markdown. Open **Activity** to review a run or choose **New routine** to schedule work.

Enter the task and timing in your own words or pick a timing suggestion. **Review in chat** prepares an editable request for the selected bot. Send it to discuss the time zone and per-run budget. The bot needs permission to manage its own schedules and the ordinary approval checks still apply. **Set up manually** offers hourly, daily and weekday presets plus a custom schedule.

The composer shows whether the local tool agent is connected. The desktop starts and
enrols the packaged worker automatically. **Set up tools** shows the connection problem.
**Auto-approve tools** covers eligible actions. Sensitive actions still require confirmation.
A project path in your draft brings up **Share folder** before sending. Review the folder
and select **Allow access** to let all bots using the local agent read and write there.
This reconnects the agent and places the resolved path in the editable draft. Send when
ready. **Folder access → Stop sharing** reconnects without that folder. The extra root is
kept in a temporary configuration for the current session only.

The title bar has separate maximize and full-screen controls. Use the inward arrows to
exit full screen. Chat follows the latest message through resizes until you scroll up.

The first question updates the conversation title in the header
immediately. When the person scrolls up, a **Jump to latest** control returns to the newest block
and resumes follow-bottom scrolling.

### The wizard

Seven screens: name, owner, how you work, models, network, team, summary. A segmented progress bar
and “Step N of 7” in the head. The body is content-height up to 620 px, with the footer below it and
a bottom pad so the last row is never clipped. The primary action is the accent; Skip is a text
action; Back is secondary. The model step shows provider presets as readable choice cards rather than
small chips, and **Continue without a model** is always visible while a provider is chosen instead of
appearing only after a failed Next. Local loopback presets (Ollama and vLLM) are shown before the
hosted presets, and a loopback provider says it needs no internet and may have no API key. The
summary uses human labels and offers Edit on each row.

### The empty conversation

The empty conversation uses the real model state, not a guessed task. When a model can answer it
shows **Send your first question**, the current model and cost context, and three starter prompt
cards. Each card has **Edit** (put the prompt in the composer) and **Ask** (send that explicit
prompt); the model and cost stay visible above them. When no model is connected it shows the reason
and one **Connect a model** action that opens Settings → Models; it does not offer a starter task
that would fail. After first-run setup with a model, the window leaves a starter question in the
composer and says to send it, but never sends a call automatically. The first question updates the
conversation title from “New conversation” to the question's subject as soon as the turn is stored.

## Bot-to-bot communication

The envelope in §7.26 is the source. The UI does not invent a message shape.

- **Thread:** human right, bots left, handoff capsule centred, approval card amber.
- **Identity:** sender, role, recipient, time, kind, origin, delivery state, and routing supervisor
  (when the hub relayed through one) are text. Colour reinforces. Bot rows, Context overview, and
  Manage Team also show squad and role as words where the hub already supplies them; a role remains a
  label, not a permission.
- **Tool work:** compact activity lines; open one to read the full action.
- **Origin:** the hub stamps `human`, `bot`, `system`, or `trigger`; a body that claims to be human
  still says `bot`.
- **Secrecy:** a message never carries a value. It may carry a reference.
- **Full history:** `GET /messages/threads` returns the complete stored messages of the newest
  threads and `GET /messages/thread?thread_id=<id>` returns one thread's complete history, oldest
  first, including rows older than the recent-traffic window. Both are window-only reads (ADR 0069); opening
  a thread in Context → Messages fetches its full history directly.
- **Long threads:** collapse into “N messages between A and B”, expandable to the complete history.
- **The same component** draws the thread, the mailbox, and the trace's message node.

See [the diagram](assets/bot-communication.svg) for the envelope, the thread, and the
flow side by side.

## The live trace

A run is one event list. The thread and the trace are two projections of it.

- **Nodes:** You, the selected bot, tools (folded under their bot), each handoff, the approval gate,
  the result.
- **State:** queued, running, waiting, blocked, failed, done. A state is a word and a colour.
- **Edges:** solid for a message, dashed for a handoff, amber for a human decision.
- **Actions:** click a node to filter the thread; open the event log; replay a finished run.
- **Layout:** right column on wide windows; a bottom sheet or a horizontal step strip on a phone.
- **Honesty:** no invented progress. If the hub has not emitted an event, the node is queued.

The hub exposes `/window/trace?since=<id>` with `run.started`, `model.asked`, `model.delta`,
`tool.started`, `tool.finished`, `run.finished`, `run.failed`, and `run.cancelled` events. Each
event carries the clipped tool action and no tool result text; a `model.delta` carries the bounded,
redacted content delta of a streamed answer. The provider client asks for OpenAI-compatible SSE
when the loop has a trace sink, emits each content delta as it arrives, and accumulates tool-call
deltas by index into the same assistant shape. The desktop's simple non-tool turn (no connected
machine, and a plain `model` + `messages` body) uses the same streaming client: the hub writes its
deltas to the trace and still returns the JSON completion, so the window sees live text there too.
A provider that answers plain JSON instead falls back to the non-streaming parse and emits no
invented deltas. A pass-through body with extra fields still forwards unchanged.

The desktop polls `/window/trace` while a turn runs and applies `model.delta` to the live
run/answer line in the RUN panel; tool rows keep the same tool, decision, risk, and state words as
the audit-backed trace. `/window/audit` remains the fallback when the typed endpoint is unavailable.
Every hub event is also persisted to the `run_events` table through an asynchronous single writer,
so the ring buffer can move on or the hub can restart without losing a run. `GET
/window/trace?run=<run_id>` reads one run's stored rows oldest first and never re-runs a tool or
re-asks an approval. `GET /window/trace/runs?limit=<n>` lists recent persisted runs grouped by
`run_id` with actor, first/last time, state, and event count, newest first. A finished run has a
read-only **Replay** control in the RUN panel that steps through the event list with Prev/Next
without sending any write to the hub. The RUN area also has a **Run history** picker: choosing an
older stored run fetches its rows with `/window/trace?run=<run_id>` and uses the same read-only
Prev/Next/Close replay controls; it never invents a step or executes anything.

The hub's minute sweep (`deferred::run`) prunes stored run events: finished runs older than 30 days
are removed as whole runs, the table is capped at 20,000 rows by deleting the oldest non-protected
runs, and a run whose last state is `running` or whose last event is inside the last hour is kept
for current replay. Honest limits: a stopped run still stops at the next loop boundary rather than
killing a tool call already running; the simple non-tool streaming slice covers the local window's
plain model/messages request, not a pass-through request with extra provider fields.

## Hub view

The hub view is the installation seen as a place: the hub in the centre, bots and machines around it,
messages travelling between them, and a small terminal under each bot. The default is a **2D map**;
**3D orbit** is optional and starts no graphics context until it is chosen. The concept is in
[hub-orbit.html](assets/hub-orbit.html), with [2D](assets/hub-orbit-2d.png) and
[3D](assets/hub-orbit-3d.png) stills. The product and performance rules are in
[hub-view.md](../features/hub-view.md).

The view is read-only. It selects a bot and opens its conversation; it never sends, approves, or
changes a model. In 3D, the selected bot opens the full terminal and every other bot gets one line;
the toggle “Terminals: all” is remembered for the session. The software projection is the first
shipping path because it keeps the GPU idle; an optional GL backend is a feature-gated later slice.

## Manage

**Manage** is the manager's read-only view, separate from the conversation and the hub. It opens on
**Overview**: spend for the selected range, active agents, queue and approvals, an hourly stacked
spend chart, the agent table, recent runs, and needs-attention cards. The other sections are Team,
Agents, Costs, Runs, and Alerts. The range is Last hour / Today / 7 days / Custom; the default is
Last hour.

The visual concept is [manage-dashboard.html](assets/manage-dashboard.html), with a
[still](assets/manage-dashboard.png). The data and privacy rules are in
[management-dashboard.md](../features/management-dashboard.md).

The dashboard never writes, approves, or returns a secret. A person's spend is aggregate-only until
a team role grants more. Every chart has a text value and a table alternative; the view is not a
second console for starting work. The Team tab's **Export CSV** writes the teams, members, role
bindings, invitations, and visible per-person spend for the current range to the path the person
names; a value the hub did not give that viewer stays empty rather than becoming zero.

## Settings

Settings has five goal-based groups: **Models**, **Work**, **Teams**, **Security**, and **Advanced**.
**Models** holds the provider connection card, **Fetch models** with the discovered chat models and
prices, the provider key pool, and the model roles. **Work** holds the profile, surfaces, domain
packs, memory, deferred work, connectors, and glossary. **Teams** holds the Tailscale network, teams,
roles and bindings, provider grants, requests, reviews, peers, and audit export. **Security** holds
the checklist, standing grants, budgets, project/tool narrowing, and squad pools. **Advanced** holds
the installation identity, manager dashboard, and live broadcast.

The provider connection card shows presets as choice cards, with local loopback presets first, then
name, base URL, and API key. Providers added from the command line are owned by the acting account;
the card lists them beside the installation's provider, shows which one is active, and edits, key
pools, Fetch models, and model roles resolve that same row instead of reporting “No provider yet.”
Raw model lists, reasoning dialect, extra headers, and the enabled switch live behind the
`settings-provider-advanced` disclosure. **Fetch models** persists and displays the chat-capable
models with their prices through the existing discovery and price store. A loopback provider is
labelled as local: no internet and no key required. Settings search is a real filter over groups and
fields; choosing a result jumps to its group. Settings keeps the 680 px content cap, named Close,
sticky dirty bar, accessible labels, and 12 px minimum text, and does not draw a panel whose route is
not available. Settings opens on the last group the person visited; the group is stored as a window
preference (`GET`/`POST /ui-preferences`, window only, ADR 0069). **Work** also has a **Window** card with
**Reduce motion**, which is stored and shown in every surface; a fresh profile with no stored choice
follows the platform preference (`AERIE_REDUCED_MOTION` overrides it for tests, then GNOME/Cinnamon/
MATE/KDE, macOS `reduceMotion`, or Windows `MinAnimate`). Turning reduced motion on locks the hub
view's own Motion switch off.

## Key pool

Settings → Models keeps the provider connection card and a **Key pool** card. The first build shows
healthy, disabled, quarantined, at-cap, and rate-limited keys, today's tokens and month cost against
each cap, and the key that will answer next. A **Manage keys** drawer holds the actions: enable,
disable, clear, test, remove (two-step), edit caps, set a rolling rate, pause with a reason, and add.
Expanding a row shows per-model usage today and the last refusal.

The hub view has a **GL orbit** action in 3D mode. It starts the optional `aerie-orbit` binary
(glutin + glow) in its own window; the desktop passes the window secret in its environment so its
`/window/scene` read is trusted (ADR 0069). A build without that binary says so in the status line.

The Messages tab has a **Reply to {bot}** composer. The text is kept when the send fails, one
automatic retry runs first, and a **Retry** button sends the same text again. Settings → Teams lists
each role binding and lets a manager bind a role to a member on the team scope or revoke it.

Settings → Management shows the live broadcast switch, the TV token once in a read-only field, and
the sentence that turning it off revokes the token. The field is empty on every later read. A
broadcast address field, saved in the store, and **Check** action read the separate process's
`/health` and show its bot count, TV viewers, HLS state, and ffmpeg version. The key
value is write-only: the card never reads one back. The wider drawer concept adds cap editing, pause
with a reason, and per-model expansion; it is the next slice.

The visual concept is [key-pool.html](assets/key-pool.html), with a [still](assets/key-pool.png) and
the native card [here](assets/key-pool-native.png). The
selection, cap, quarantine, API, and empty/blocked rules are in
[key-pool.md](../features/key-pool.md). A non-empty pool means the provider key above is not used;
if every key is unavailable, a request is refused rather than silently falling back.

## Accessibility

- Every control has an `accessible-role` and an `accessible-label`; a glyph on a `TouchArea` is not a
  button until it says so.
- Focus is visible on every surface, including the composer and the rail.
- Contrast is 4.5:1 for body text and 3:1 for large text; an urgent message also carries the word
  “urgent”.
- `AppWindow.reduced-motion` stops the live pulse timer, zeroes the guarded transition durations,
  and reaches the hub view as `motion: hub-motion && !reduced-motion` with the local Motion switch
  locked off. Motion is limited to the live streaming indicator, the current trace node, and the
  newest handoff capsule while work is live; finished rows and decorative chrome stay still. The
  Settings → Work **Window** card stores the choice in the hub's window preferences and it survives
  a restart; a profile with no stored choice follows the platform preference, and
  `AERIE_REDUCED_MOTION` overrides the probe.
- Keyboard: Tab reaches every control; Enter sends; Shift+Enter is a new line; Escape closes a
  drawer, not the wizard.

## Implementation notes

- The window is Slint. `crates/desktop/ui/theme.slint` holds the colour, radius, spacing, and motion
  tokens; `crates/desktop/ui/icons.slint` holds the shared vector icon set. The main surfaces use
  those tokens rather than copying literals.
- `crates/desktop/src/transcript.rs` owns the folding and the row labels. A second bot must not need
  a second transcript renderer.
- The hub's `/window/trace` feed is the source for the live trace, and `run_events` is its durable
  replay copy; `/window/audit` remains the fallback when the typed feed is unavailable.
- The UI writes nothing new for a visual change. A settings drawer reuses the existing callbacks.
- Client-side decoration is the Slint 1.18 + winit path: `no-frame`, `WindowMoveArea`, `minimized`,
  `maximized`, and `close()`. Mobile keeps its platform frame (`window-controls: false`). No native
  system menu, snap layout, or window-manager-specific title-bar behaviour is added by the custom
  bar.
