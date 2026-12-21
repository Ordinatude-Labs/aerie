# Desktop usability improvement plan

Status: draft.

This plan turns the score gaps in the [desktop usability review](desktop-usability-review.md) into
work packages. The baseline scores describe the 12 November 2026 build. They are not a fresh
measurement. Re-score with the same rubric after each wave.

Parent: [docs/README.md](../README.md).

## Goals and targets

Keep the two strong areas at their current level and raise the six lower ones.

| Dimension | Baseline | Target | Main evidence to re-score |
|---|---:|---:|---|
| Structure / explainability | 9 | 9 | One conversation model, compact tool lines, visible policy and approvals |
| Time to first useful message | 4 | 7 | A new profile reaches a useful answer without guessing or typing model names |
| Conversation legibility | 4 | 7 | Every row carries identity, time, and thread context; safe rich content renders |
| Run and progress visibility | 2 | 7 | A long turn streams, can be stopped, and a finished run can be replayed |
| Bot collaboration UI | 3 | 5–6 | Bot threads, roles, handoffs, and approvals are readable in context |
| Visual polish | 4 | 7 | One token system, real icons, matched chrome, restrained motion |
| Trust and approvals | 9 | 9 | No convenience removes a human gate or hides a consequence |
| Settings simplicity | 3 | 7 | Everyday setup is short; advanced controls are behind Advanced |

These are targets, not measured results. A score rises only after a person walks the flow and the
reviewer records the same rubric again.

## Rules

- **No invented state.** A progress row, badge, or count comes from a real hub row or event.
- **Bot-owned conversations by default.** Project association is optional attribution for people who
  use projects.
- **A filtered bot-thread view is enough.** A person reviews a bot thread in **Context → Messages**;
  there is no separate direct bot-to-bot surface.
- **The local desktop first run has no password gate.** The platform key store holds the installation
  key. The separate account and API-key boundary stays for the CLI and remote clients.
- **Air-gapped units are normal.** A feature must not require internet access.
- **Keep trust.** A simpler surface must not hide a permission, an approval, or an audit fact.

## Wave 0 — finish the in-flight foundation

These branches are in progress now. Land them before the score-focused waves.

| Work package | State | Done when |
|---|---|---|
| Mailbox read/delivered state | Landed | `mailbox_messages` stores delivery/read timestamps; bot reads mark delivered; the window marks human threads read; Messages shows real unread/undelivered/needs-decision counts |
| Transcript sender/thread metadata and Open bot thread | Landed | Stored messages carry sender/thread; clicking a bot-thread item opens that filtered thread in Context → Messages for read-only review |
| Passwordless local first run | Landed | The desktop wizard asks for no password; the local owner is created without a password gate; CLI/remote auth is unchanged |
| Token-level streaming and replay | Landed | Provider deltas become live model events on the tool loop and the simple non-tool desktop path (plain JSON providers emit none); the run panel shows them; a finished run has a read-only replay. The window replays the last finished run and older runs chosen from the run-history picker; `GET /window/trace?run=<run_id>` reads stored events, `GET /window/trace/runs?limit=...` lists them, and the minute sweep prunes old or excess run events while protecting active and recent runs |
| Per-person/team roles and broadcast scope | Landed | The Manage Team view lists real teams, members, roles, and per-person spend; Settings selects the broadcast scope and the optional ffmpeg broadcast is documented and verified. Team CSV export remains a follow-up |

## Wave 1 — time to first useful message

Target: move from **4 to 7**.

Progress on `feat/time-settings`: Settings → Models has a preset-card connection form with
**Fetch models** displaying and persisting chat models and prices, raw fields behind the
`settings-provider-advanced` disclosure, and explicit loopback wording. The first-run Models step
shows preset cards and a visible **Continue without a model** action. The empty conversation and
post-setup flow show a starter prompt with model/cost context when connected, or one **Connect a
model** action when not. The Xvfb walkthrough at 1180x800, 720x800, and 1440x900 was run on
21 December 2026; see the walkthrough record at the end of this document.

### Work packages

1. **Provider connection card.** Replace the long provider form as the first path with a card:
   choose a preset, paste a key, **Fetch models**, see the discovered chat models and prices, choose a
   sensible default, and **Test**. Keep the full form behind **Advanced**.
2. **Short local first run.** Keep the wizard to the questions that change the first answer: name,
   owner, and model (or continue without one). Record network and team as local defaults unless the
   person opens them. Use the passwordless path from Wave 0.
3. **Useful empty state.** The empty conversation offers actions that fit the connected model and
   available machine. If no model exists, show one **Connect a model** action and the reason. Do not
   offer a task that will fail immediately.
4. **First-answer check.** After setup, run one small example or show the exact next prompt. Say what
   will happen and what it costs before the first call when a price is known.
5. **Offline path.** A local or loopback provider is a first-class choice. A hub with no internet
   still completes setup and explains what is local and what needs a model.

### Done when

A person with a fresh profile can connect a provider and send a working question without typing a
model name, a password, or a base URL from memory. A walkthrough under Xvfb records the exact steps
and screenshots at the default size and at 720 px.

## Wave 2 — conversation legibility

Target: move from **4 to 7**.

### Work packages

1. **Row identity.** Draw the selected bot's name, role where known, and time on every assistant row.
   Keep the sender and thread metadata from Wave 0.
2. **Read-only bot-thread review.** Show a link or action on a row that belongs to a bot thread. The
   action opens the thread in Context → Messages. The thread is readable; replies remain explicit.
3. **Safe rich content.** Render Markdown, fenced code, links, and file references as safe text
   components. Never inject HTML. Copy controls work for code and message text.
4. **Conversation navigation.** Add conversation search, an outline of user turns, and clear
   unread/active markers. Keep **+ New** and **History** visible.
5. **Long exchanges.** Collapse long bot threads into “N messages between A and B” and expand in
   place. Keep the answer first and the tool work compact.

### Done when

A person can read who said what, when, and in which thread without leaving the window. A long reply
with code is readable, copyable, and safe.

## Wave 3 — run and progress visibility

Target: move from **2 to 7**.

### Work packages

1. **Stream the answer.** Stream provider deltas into the transcript or a live run line as they
   arrive. Fall back honestly when a provider cannot stream.
2. **Run bar.** Show queued, running, waiting for approval, blocked, failed, done, elapsed time,
   current step, and queue depth. Stop stays in the send slot while a run is active.
3. **Tool and stage timing.** Show each tool as it starts and finishes, with clipped action and
   decision. Do not show a result body or a secret.
4. **Persist and replay.** Keep an event list per run and open it from the run history. Replay steps
   through the stored events without re-running a tool or re-asking an approval.
5. **Failure clarity.** A stop, a policy refusal, a provider refusal, and a network failure have
   different words and different next actions.

### Done when

A long turn visibly advances, can be stopped, and ends with a run list that a person can reopen and
step through later. The trace and transcript agree on the same run.

## Wave 4 — settings simplicity

Target: move from **3 to 7**.

Progress on `feat/time-settings`: Settings navigation is grouped as **Models**, **Work**, **Teams**,
**Security**, and **Advanced** with a real group/field search and jump. The provider connection card
leads Models, with raw provider fields behind **Advanced** and route-not-connected placeholders
removed. The 680 px column, Close control, sticky dirty bar, accessibility labels, and 12 px minimum
typography remain guarded by static tests. Remembering the last section across restarts and the full
team and role surface remain follow-ups.

### Work packages

1. **Goal-based sections.** Group Settings as **Models**, **Work**, **Teams**, **Security**, and
   **Advanced**. Keep the left navigation, 680-pixel content column, Close control, and dirty bar.
2. **Provider setup first.** Make the provider card the primary Models view. Put raw model lists,
   headers, reasoning dialect, and routing controls under **Advanced**.
3. **Remove placeholder controls.** A build that cannot save a panel should not draw the panel. Do
   not show “route not connected” in shipped UI.
4. **Team and role surface.** Show members, bindings, and per-person spend in one place. A role
   permission controls whether another person's spend is visible.
5. **Progressive explanation.** Move long operator rules behind **Why?**. Keep one-line empty states
   and one action.
6. **Search and return.** Add Settings search and remember the last section visited. A failed save
   keeps the draft and says what to fix next to the field.

### Done when

A person can change a provider, a model role, or a team binding without scrolling past unrelated
subjects or reading command-line vocabulary. Every visible control saves or states why it cannot.

## Wave 5 — bot collaboration UI

Target: move from **3 to 5–6**.

Progress on `feat/polish-collab`: Bot rows, Context **Overview**, and Manage Team show squad and role
as words where the hub already supplies them (including the squad supervisor label); the Context
overview keeps the reminder that a role is a label, not a permission. Context → **Messages** carries
a factual read-only review line with real message, handoff, and decision counts, shows sender role
and origin on rows, keeps long-thread fold/expand, and gives the newest live handoff capsule
restrained motion. Approval cards now lead with **Approval needed** and show the requester's role and
grant scope; their answers stay neutral and human-owned. No separate direct bot-to-bot surface was
added. The `reduced-motion` property is exposed but not yet persisted.

### Work packages

1. **Filtered thread review.** Finish the Wave 0 link from conversation and message rows to the
   filtered Context → Messages thread. Show sender, role, recipient, kind, origin, time, and handoff
   capsule as words.
2. **Squad roles and grants.** Surface squad members and their roles where a person assigns work.
   Show which grants and budgets constrain a bot without turning a role into a permission.
3. **Team roles and per-person view.** Show team members, role bindings, invitations, and per-person
   spend for the owner or a role allowed to read it. Default to aggregate counts for everyone else.
4. **Handoff summary.** Collapse long bot exchanges into a readable summary line with the parties
   and task. Expand to the full read-only thread.
5. **Approval context.** Keep approval cards human-owned. The card names the requesting bot and its
   colour never styles the Approve control.

### Done when

A person can open a bot thread from the conversation, understand who did what, and review the full
exchange without using the command line.

## Wave 6 — visual polish

Target: move from **4 to 7**.

Progress on `feat/polish-collab`: The desktop window uses a client-side title bar (`Window.no-frame`,
`WindowMoveArea`, resizable border) with the robot lockup and accessible minimize, maximize/restore,
and close controls; mobile keeps the platform frame. Shell and composer controls use the shared
vector set in `ui/icons.slint` instead of text glyphs, with accessible labels and 44 px targets. A
live phase animates only the streaming/live indicator, the current trace node, and the newest live
handoff capsule, and `AppWindow.reduced-motion` stops the timer and zeroes the durations (it also
reaches the hub view). New `AerieTheme` radius, spacing, motion, and semantic colour tokens are
applied to the touched shell, composer, overview, Messages, and Manage Team surfaces; static guards
cover the icons, chrome, reduced motion, tokens, and 12 px/AA rules. The 720 px and 1440 px
walkthrough screenshots were captured on 21 December 2026 and the defects they exposed were fixed.

### Work packages

1. **Chrome.** Match the system title bar theme or use client-side decoration with a readable
   lockup. Keep the robot mark as the product identity.
2. **Icons.** Replace text glyphs in the menu, attach, permissions, send, stop, close, copy, and
   history controls with one icon set. Keep an accessible label on every control.
3. **Motion.** Animate only live streaming, the handoff capsule, and the current trace node. Respect
   reduced motion.
4. **Density and surfaces.** Apply one radius, spacing, and elevation scale across the shell,
   wizard, chat, composer, context rail, settings, Manage, and Hub. Keep secondary text at 12 px
   or larger and at AA contrast.
5. **Visual regression.** Capture screenshots at 720 px and 1440 px for each main surface and compare
   them in review. Keep the existing static usability guards.

### Done when

The same control looks and behaves the same on every surface, and screenshots at both sizes read as
one product without known contrast failures.

## Wave 7 — re-score and close

Re-run the desktop usability review with the same rubric and a fresh build under Xvfb. Record:

- the build hash, date, profile, and sizes tested;
- each baseline and new score with one sentence of evidence;
- any finding that regressed;
- the next smallest gap if a target was missed.

Do not change the rubric to improve a score. Keep the trust and explainability score as a
regression gate: a convenience feature that hides a gate does not ship.

## Walkthrough record — 21 December 2026

- **Build:** `target/debug/aerie-desktop` after PR #1455, with the walkthrough fixes below.
- **Environment:** Xvfb `:99`, fresh profile under `HOME=/tmp/opencode/aerie-walk3` and the existing
  completed profile for the main-screen checks. Sizes: 1180x800 default, 720x800 compact via
  `AERIE_UI_PREVIEW=720x800`, and 1440x900 via `AERIE_UI_PREVIEW=1440x900`.
- **Walked:** first-run name, passwordless owner, Solo profile, Models presets and visible
  Continue without a model, local defaults, summary Edit rows, Finish; empty conversation; Settings
  Models in desktop and compact layouts; main shell at all three sizes.
- **Findings fixed during the walkthrough:**
  - Option cards clipped two-line descriptions and overlapped the next control; the option height
    was raised and the simple wizard steps use a shorter card while profile/models/summary keep
    their full height.
  - The sticky Settings bar was rendered in the main right rail while Settings was closed; it now
    lives in the Settings content column only.
  - Context tabs truncated their labels in the right rail; empty tabs are hidden and the rail is
    300 px wide.
  - The composer's bottom controls were clipped at 800 px; the transcript now stretches to the
    remaining height.
  - The custom title bar controls sat mid-bar and the computer chip expanded; the bar spans the
    window and the chip keeps its preferred width.
  - Owner-step copy named the platform key store even on a file-key fallback; it now says the key
    is held locally.
  - The no-file-dialog path field stretched vertically in compact layout; it now keeps the field
    height.
- **Not exercised in this walkthrough:** a live provider call with a real key (the profile has no
  model connected), so streaming and replay were verified by the automated streaming test rather
  than a screenshot. The Xvfb session has no desktop portal, so the fallback attach-path field is
  visible; a real desktop with a portal hides it.
