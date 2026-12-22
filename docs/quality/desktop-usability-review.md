# Desktop usability review

Status: current as of 21 December 2026.

This is a usability and visual review of the desktop window, with a remediation plan. It is not a
security review and it does not reopen a settled decision. The acceptance criteria for the work are
at the end of each phase.

- **Build reviewed:** `target/debug/aerie-desktop`, 12 November 2026, in a new profile under Xvfb.
- **Source read:** `crates/desktop/ui/app.slint`, `crates/desktop/src/lib.rs`,
  `crates/desktop/src/transcript.rs`, `crates/desktop/src/hub.rs`.
- **Compared with:** the Grok Bot chat workflow (`Chat` panel, inline tool rows, checklist, composer
  context), from screenshots dated September 2026. Grok Bot is closed source; the comparison is of
  the visible interaction, not its implementation.
- **No repository files were changed for the review itself.**

## Artifacts

| Artifact | What it is |
|---|---|
| [aerie-concept.png](../architecture/assets/aerie-concept.png) | The proposed conversation, bot handoff, inline approval, and live trace |
| [aerie-concept.html](../architecture/assets/aerie-concept.html) | The same concept, self-contained and interactive (`Proposed` / `Current`) |
| [aerie-current.png](../architecture/assets/aerie-current.png) | The build that was reviewed |
| [aerie-empty.png](../architecture/assets/aerie-empty.png) | The empty conversation after this pass: prompts and a model action |
| [bot-communication.svg](../architecture/assets/bot-communication.svg) | The envelope, the chat rendering, and the live flow side by side |
| [ui.md](../architecture/ui.md) | The design language and component rules this pass should converge on |

## The short version

Aerie is **simpler to explain than Grok Bot, but harder to use**. Three columns and one conversation
are a clear model, and the trust model — visible permissions, human approval, local-first — is worth
protecting. Today the window reads like an operations console around an empty chat:

- the conversation has no history and no visible new-thread control;
- the transcript has one assistant identity (“Aerie”) no matter which bot answered;
- a running turn has no elapsed state, no stop, and no streaming;
- the first run can dead-end on the model step;
- settings is a single 1,100-pixel-wide scroll;
- the most legible text is the footer's loopback address and data path.

If simplicity means “easy to describe”, Aerie wins. If it means “easy to get work done”, Grok Bot
wins today. The design direction to close that gap is **calm cockpit, vivid work**: quiet chrome, a
conversation that carries the detail, and one live view of what the run is doing.

## What already works

- **Chat is always present.** No navigation away from the conversation. Keep this.
- **“Said” versus “did” is right.** Tool calls fold into compact lines; the answer comes first.
  §7.49.273 is a good decision and should not be undone by richer bubbles.
- **Trust is visible.** The permission control is in the composer, approvals are in context, and a
  model cannot approve its own work.
- **The bot art is distinctive.** The robot and per-bot body colours are the most human thing in the
  product. The Customize panel is the best-looking screen in the build.
- **The copy is honest.** It says what is stored, skipped, or impossible. Compress it; do not replace
  it with marketing.

## Findings

Severity: **P0** blocks or misleads a first-time user; **P1** adds daily friction; **P2** is visual or
consistency work. Each finding has a stable id so the implementation plan can cite it.

### P0

| Id | Finding | Evidence | Fix |
|---|---|---|---|
| UX-01 | **The model step can dead-end.** “Use a model provider” is selected by default, the fields are empty, and `Next` is disabled. “No model provider” is a separate option below; only “Skip this step” proceeds. No sentence says why. | Walked the real first run. `models-valid` in `app.slint`; `SetupOption` has no visible radio/check. | A real radio/check on every choice; an inline reason above the fields; a **Continue without a model** action when the provider is incomplete. Done when a person can reach Finish from either branch without guessing. |
| UX-02 | **Every assistant is called “Aerie”.** `transcript::rows` hard-codes the label. There is no sender id, role, or time on a row. | `crates/desktop/src/transcript.rs` (`role: if mine { "You" } else { "Aerie" }`). | Carry the sender on the message and name the row from it. Add a `rows_named` path first so the public `rows` API stays stable; pass the selected bot's name from `paint_chat`. This is a prerequisite for bot-to-bot bubbles. |
| UX-03 | **No visible history and no New conversation.** The left column is bots only. | Main window; no thread control in `app.slint`. | A **+ New** action and a Recent list grouped by bot, or a thread switcher in the chat header. Done when a person can return to yesterday's conversation and start a clean one without touching a command line. |
| UX-04 | **No run state.** No stop, no elapsed time, no streaming, no retry. “Waiting…” in the placeholder is the only sign. | Composer callbacks; `ChatMessage` has role and content only. | A run bar above the composer with elapsed time and **Stop**; stream step events (see the event contract below). Done when a long turn can be stopped and the person can see it is alive. |
| UX-19 | **The wizard does not trap focus.** `Tab` moved from the card to the **New bot** field in the bot column behind the modal, and typing landed there. In the account step `Tab` did not leave the password field at all, and Space typed a space into it. The background shell was live while the wizard was the only legal surface. | Keyboard-only walk of the first run. | Hide the three-column shell and the footer while the wizard is open and disable the top-bar menu and picker. Done when `Tab` cycles only inside the card and a click outside cannot reach a control. |

### P1

| Id | Finding | Fix |
|---|---|---|
| UX-05 | The wizard's seven screens have only a thin 4-pixel segment bar and no “Step 4 of 7” label. The summary shows raw tokens (`solo`, `skip`, `not now`). | Add the step count; brighten the active segment; map values to human labels in `fill_wizard_summary`; make each summary row editable. |
| UX-06 | The last summary rows are clipped against the footer and the card is a fixed 640×620 with a large blank lower half. | Content-height card up to 620; bottom padding in the scroll; the footer separated by a rule; test at 720 px and at the default size. |
| UX-07 | Settings is one 1,100-pixel-wide form: provider, roles, packs, installation, work profile, network, grants, teams. “Model roles” is cut by the footer; there is no close or back control. | A settings drawer with a left nav (Providers, Models, Work, Network, Teams, Security, Advanced), a 680-pixel content column, a sticky save bar, dirty state, and a real Close. Move internals under “Why?”. |
| UX-08 | The right rail is a junk drawer: Files, Computer, hidden-board prose, hidden-workspace prose, Secrets, Messages. “Computer / Asleep / Start” is an orphaned primary button. | A tabbed **Context** panel with counts (Overview, Files, Secrets, Messages), one-line empty states, and computer state as a top-bar chip. Hide empty sections. |
| UX-09 | The composer says “Ask” for the permission mode, next to the model and the send arrow. Attach, send, and permission controls are 23–32 px high despite the 44 px target note. | “Ask before tools” with a shield; one run-settings chip for model + tokens; send and stop share one button slot; 44 px hit areas; real icons. |
| UX-11 | The layout is fixed at 232 px + 280 px and only becomes compact below 720 px; at 800 px the conversation is about 250 px wide after padding. | Move the compact breakpoint to about 1024 px, or make both side columns collapsible. |
| UX-12 | Mailbox rows are 56 px, truncate the body, and show urgency by colour alone; there is no reply. | Draw a message as a bubble with sender, kind, origin, and the full body; link it to the bot thread. Keep a mailbox badge for undelivered or unread work. |

### P2

| Id | Finding | Fix |
|---|---|---|
| UX-13 | The palette is flat: two greys and one blue, almost no elevation or motion. | Ink background, three surface levels, a blue action colour, per-bot hue only on avatar/ring/edge, 12–16 px radii, motion only for streaming and flow. |
| UX-14 | Hints are often 10–11 px in `#6f7885`; on `#1b1f26` that is 3.7:1, below AA (2.9:1 on `#2b313b`). | 12 px minimum, `#a3adbb` for secondary text (6.5:1), and a real scale: 12 / 13 / 15 / 18 / 24. One sans and one mono. |
| UX-15 | Primary actions do not read as primary: wizard Next is the same grey as Back/Skip, Settings has three equal buttons. Selection styles vary between a fill, a white ring, and a blue fill. | One primary button per view; one selected pattern (fill + ring + check); one destructive colour. |
| UX-16 | A light system title bar sits above a dark custom bar; the robot is 15×23 px beside the wordmark. | Client-side decoration or system-theme matching; make the robot the lockup. |
| UX-17 | Empty states explain internal rules (“The board is hidden by the usage profile…”); the footer is developer telemetry in 9 px. | One line and one action; internals behind “Why?”. Footer: “Hub healthy · 1 machine · Auto model”, with details in a popover. |
| UX-18 | Custom `TouchArea`s have no accessible role or label; the menu, attach, permission, and send glyphs are text on rectangles. | Use Slint's `accessible-role` and `accessible-label` on every control; keep focus visible; never use colour alone. |

## Remediation plan

The phases are ordered by the cost of leaving them undone, not by visual impact. Every phase keeps
the product's boundaries: one owner, no fake multi-user, no secret ever returned to a page, and a
human decision that a bot cannot make.

### Phase A — make the first run and the frame trustworthy

1. **Wizard choices.** Extend `SetupOption` with a radio/check and a stronger selected state. Add a
   “Continue without a model” action to the Models step when the provider is incomplete, and a hint
   naming the missing field. Add “Step N of 7” to the header and brighten the active segment. Hide
   and disable the shell behind the wizard so focus cannot leave the card (UX-19).
2. **Summary.** Humanise the profile, network, team, and model values in `fill_wizard_summary`; add
   Edit links; keep the last row clear of the footer.
3. **Sender.** Add `rows_named(messages, assistant, …)` to `transcript.rs`; `paint_chat` passes the
   selected bot's name. Keep `rows` as the default “Aerie” for existing callers and tests.
4. **Mailbox.** Draw each message as a wrapped bubble with sender, origin, kind, and time; no
   truncation. Do not invent a reply control until the send route is wired.

**Done when:** a new user can finish setup with or without a model without guessing; the summary
shows words a person recognises; a second bot's reply is labelled with that bot; a mailbox message is
readable without opening a log.

### Phase B — make the conversation a workspace

1. Add **New conversation** and a Recent list. A conversation belongs to one bot; the list is grouped
   by bot and the bot column remains the primary filter.
2. Replace the empty state with three task suggestions and a **Connect a model** card when no model
   is available. Disable the composer with the reason and the action, not a silent failure.
3. Add the run bar: elapsed time, queue depth, **Stop**, and a retry on a finished reply.
4. Add message actions: copy, retry, quote, and “open bot thread” where the message is a bot-to-bot
   one.

**Done when:** a person can start, stop, return to, and retry a turn without leaving the window.

### Phase C — settings and context

1. Move Settings into a drawer with a left nav and a 680-pixel column. Keep the existing callbacks;
   this is a layout change, not a new write path.
2. Make the right rail **Context** with tabs and counts. Move computer status to a chip.
3. Delete the “hidden surface” paragraphs from empty states; put them under “Why?”.

**Done when:** a provider can be changed without scrolling past four other subjects; an empty panel
takes one line, not a paragraph; the computer's state is visible without a primary button in the rail.

### Phase D — bot-to-bot and the live trace

This is the only phase with a protocol prerequisite. The transcript currently receives messages only
after a turn completes and `ChatMessage` has no sender. The live trace cannot be honest until the hub
emits events.

1. **Event stream.** Add an SSE or WebSocket channel from the hub with a monotonically increasing
   run id and these events: `run.started`, `route.chosen`, `bot.assigned`, `tool.started`,
   `tool.finished`, `approval.requested`, `approval.resolved`, `message.sent`, `run.finished`,
   `run.failed`, `run.cancelled`. Include `from`, `to`, `kind`, `origin`, `reply_to`, and `thread_id`
   where they exist.
2. **One model, two views.** The thread and the trace read the same event list. The trace is not a
   second source of truth.
3. **Thread rendering.** Human on the right; bots on the left with avatar, name, role, and time; a
   handoff as a centred capsule; an approval as an amber card; tool work as compact activity lines.
   Collapse long runs into “N messages between Planner and Verifier”.
4. **Trace rendering.** A vertical path with the active node glowing, blocked approval amber, and
   failed tool red. Click a node to filter the thread. Default to the simple path; expand for squads.
   Put a one-line mini-map in the composer while a run is active.
5. **Replay.** Open a finished run from the event list and step through it. Replay never re-runs a
   tool or re-asks for an approval.

**Done when:** the diagram and the bubbles show the same exchange at the same moment, a stopped run
stops in both, and a trace opened tomorrow replays what happened without inventing a step.

### Phase E — visual system

1. Introduce a token file or a Slint `global` for colour, radius, spacing, and type; replace the
   literals in the wizard, chat, composer, rail, and status bar first.
2. Add the accent action button, the selected pattern, the bubble/bubble-edge hierarchy, and the
   per-bot hue.
3. Add motion only for the streaming caret, the handoff capsule, and the live trace; respect reduced
   motion.
4. Replace the default chrome with the system theme or client-side decoration; make the robot the
   lockup.

**Done when:** the same control looks the same on every surface; a screenshot at 720 px and 1440 px
reads as one product; every text/background pair meets 4.5:1 or has a non-text equivalent.

## This pass

The branch `feat/ux-usability-pass` starts Phase A and the visual foundation. It does not claim the
whole review is closed.

| Step | State |
|---|---|
| Review and remediation plan | Done |
| Concept, current capture, bot-communication diagram | Done |
| Wizard radio/check, step count, model escape, focus trap | Done |
| Summary in human words | Done |
| Named assistant in the transcript | Done (selected bot; multi-bot thread still Phase D) |
| Mailbox bubbles | Done |
| Settings width and Back to chat | Done (drawer still Phase C) |
| Empty state and elapsed run line | Done |
| Audit-backed run trace | Done (tool calls only; the event stream is Phase D) |
| New conversation, history, Stop/retry | New conversation, history, Stop/cancel, and Retry landed |
| Settings drawer, context tabs | Landed in Wave 2 |
| Bot-to-bot thread, live trace, event stream | Bot-to-bot threads are transparent with complete readable history in Context → Messages; live trace and event stream landed in Wave 2 |

Landed:

- `SetupOption` is a radio/check with a blue ring, so a selected card is visible without comparing
  shades of grey.
- The wizard head says “Step N of 7” and the active progress segment is the accent colour.
- The Models step names the missing field and offers **Continue without a model**; skipping is no
  longer the only way forward.
- The shell behind the wizard is hidden, the top-bar menu and picker are gone while it is open, a
  full-window modal blocker swallows clicks outside the card, the card's focus scope stays out of the
  Tab chain, and every `SetupOption` is a keyboard-focusable radio control with a visible focus ring.
  Tab cycles only through visible controls inside the card, Space chooses the focused option, and
  typing cannot land in the bot column (UX-19; `crates/desktop/tests/wizard_focus.rs`).
- The summary maps profile, network, team, and model values to the words the wizard used.
- `transcript::rows_named` lets the transcript use the selected bot's name; `rows` keeps the old
  “Aerie” default for existing callers. The conversation is still one bot's, so this is a bridge,
  not the bot-to-bot thread.
- Mailbox messages are wrapped bubbles with the sender, origin, kind, and urgency in words.
- Settings is capped at 860 logical pixels and centred, with a **Back to chat** action. The full
  drawer is still Phase C.
- The empty conversation is a “What should Aerie do?” card with three prompts and a **Connect a
  model** action when no model can answer.
- The composer counts the seconds a reply has been running and says “Working · Ns”. While it is
  busy the send slot is a **Stop** control: it calls the loopback, owner-only `POST /window/cancel`
  route, the loop stops before the next ask or tool call, and the composer says “Stopped”. A stopped
  turn keeps the prompt in the transcript and does not drain the queue.
- The right column draws a **RUN** list while a turn is in flight, read from the hub's existing
  `/window/audit` rows. A live node marks the turn, a tool appears after it finishes, and the answer
  replaces the live node when the turn ends. Nothing is invented. This is a bridge to the event
  stream, not the final live trace: there are no model tokens and no `started` event.
- A finished answer can be **retried**. The control appears under the transcript only when the turn
  is idle and the transcript ends on an answer; the retry re-sends the conversation up to that
  question, with the same words and the same attached file contents, and the new answer takes the
  old one's place in the window and in the stored conversation
  (`POST /window/conversations/<id>/messages` with `"replace": true`). A failed retry keeps the
  answer it was replacing, so the person never loses a reply to a second attempt.

Later slices landed token-level streaming, a read-only run replay, per-person/team roles, the
optional ffmpeg broadcast scope, mailbox read/delivered state, and sender/thread metadata for the
filtered **Open bot thread** flow. Persisted conversation history and New conversation landed; the
history list draws the selected bot's stored conversations and restores the newest on open.
Stop/cancel landed as cooperative cancellation at loop boundaries and an aborted in-flight provider
call. The usage ledger starts at its migration date; a tool call already running cannot be killed,
only the next one prevented. A run-history picker replays older stored runs, bounded run-event
retention runs in the minute sweep, and the simple non-tool desktop path streams provider deltas
into the trace. The remaining follow-ups closed on 21 December 2026: the Team tab exports a CSV,
the reduced-motion choice is stored and follows the platform when unset, the last Settings group is
remembered across restarts, and transcript links/attachments have explicit safe actions and
follow-bottom scrolling. A live streaming/replay walkthrough was run against a loopback
OpenAI-compatible mock provider.

## Wave 2

| Area | State |
|---|---|
| Typed run-event stream and `/window/trace` | Landed: `run.started`, `model.asked`, `tool.started`, `tool.finished`, `run.finished`, `run.failed`, `run.cancelled`; clipped action, no result, ring buffer, loopback-only |
| Stop on a running turn | Landed: composer Stop in the send slot, loopback owner-only `POST /window/cancel`, a cooperative signal checked before each ask and tool call, in-flight provider aborted, `run.cancelled` in the trace |
| Usage ledger | Landed: `usage_events`, `record`/`finish`, totals and by-hour/agent/model/provider/user/project; unpriced calls marked |
| Management switches | Landed: dashboard and broadcast off by default, owner-only, audited, broadcast token minted once and revoked on disable |
| Native hub view | Landed: Hub entry, 2D map, software-projected 3D orbit, selection, transcript-backed terminal, keyboard focus |
| Cost/context badges and hourly tally | Landed: provider usage is written to the ledger; the hub reads the 1-hour overview and draws the badge and strip |
| Usage running rows and run history | Landed: running row at start, finish in place; `/window/runs`; queue/approval counts in overview |
| Manage dashboard UI | Landed: Overview, Costs, Team, Runs, range control, agent table, active calls, queue/approvals |
| Persisted conversations | Landed: New, History, restored latest, stored turns; tool steps remain transcript-only |
| Retry an answer | Landed: Retry under an idle transcript that ends on an answer; re-asks the same words and attached file contents, replaces the answer in the transcript and in the stored conversation, and a failed retry keeps the answer it replaced |
| Bot thread and map dots | Landed: thread grouped by `thread_id`, sender/recipient/kind/origin, handoff capsule; dots for the last 20 s |
| Broadcast token UX | Landed: one-time token, rotation, scope selector, and optional external ffmpeg verification; no process starts at launch |
| Settings drawer and Context tabs | Landed: section navigation, 680-pixel content column, Close and sticky unsaved-changes bar, Context tabs with counts, computer state chip in the top bar, Management switches wired to the hub |
| Usability review remainder | Landed: summary Edit actions, Copy and Quote transcript actions, mailbox thread-to-bot link and needs-decision markers, friendly footer with status-details popover, visual tokens and 12px minimum contrast, 1024px compact breakpoint, and accessible labels on custom controls. Guarded by `crates/desktop/tests/ui_review_guards.rs`. |
| Mailbox state, transcript metadata, streaming, replay, passwordless first run, team roles, broadcast scope | Landed: real read/delivered mailbox counts and human mark-read; sender/thread metadata and filtered `Open bot thread`; passwordless local desktop first run; provider SSE token deltas with persisted run events and read-only replay; run-history picker and bounded run-event retention; simple non-tool desktop streaming; team/member/role cards with role-gated per-person spend; broadcast scope selector and verified optional ffmpeg path. Team CSV export landed with header plus team/member/binding/invitation rows and empty hidden spend. |
| Window preferences and transcript polish | Landed: `/ui-preferences` stores reduced motion and the last Settings group; Settings → Work → Window has Reduce motion; Hub Motion locks off when reduced motion is on; safe standalone links become Open/Copy link blocks; attachments render as blocks and wrap in the composer; the transcript follows new rows until scrolled up. Guarded by `ui_review_guards` and unit tests; live-walked on 21 December 2026. |

The event stream is typed, persisted to `run_events`, and replayable; a stop is cooperative rather
than a kill. The usage ledger is the one meter; the hub, dashboard, and broadcast must read it rather
than compute a second number. The broadcast remains optional and manager-enabled; it is not started
by the desktop at launch.

## Bot-to-bot rendering contract

The envelope in §7.26 is the source; the UI is a projection of it, not a second protocol.

| Field | In the UI |
|---|---|
| `from`, `to` | Avatar, name, role, and the handoff capsule's two ends |
| `kind` | Capsule label (`handoff`, `request`, `escalation`) and a plain-word sentence |
| `origin` | A badge (`human`, `bot`, `system`); colour is reinforcement, never the only signal |
| `reply_to` | The thread join; “in reply to” on hover/expand |
| `visibility` | Whether it appears in the human thread or only in the squad thread |
| `status` | Sent, delivered, read, blocked; the trace's node state uses the same words |
| `body` | The bubble text; tool work stays a compact line |

Rules:

- A human message is on the right. A bot message is on the left. A handoff is neither; it is a
  capsule between the two participants.
- The approval card is a human decision. It may name the requesting bot, but the Approve button is
  never drawn in that bot's colour.
- A message never carries a secret; a reference to a secret is a link, not a value.
- The same message must look the same in the thread, the mailbox, and the trace. Use one component.

## Live request flow contract

- **States:** queued, running, waiting for approval, blocked, failed, done. A state has a word and a
  colour; the word is the accessible label.
- **Nodes:** You, the selected bot, each tool in order, each handoff, the approval gate, the result.
  The default view collapses tools under their bot.
- **Edges:** solid for a message, dashed for a handoff, amber for a human decision. An edge only
  animates while the event is current.
- **History:** every run has an event list and a replay; a replay is read-only.
- **Layout:** right panel on wide windows; bottom sheet or horizontal step strip on a phone. Never a
  third column below 1024 px.
- **No invented progress.** If the hub has not emitted an event, the node is queued, not “working”.

## Aerie and Grok Bot (build reviewed 12 November 2026)

| Dimension | Aerie | Grok Bot |
|---|---|---|
| Structure / explainability | 9 | 6 |
| Time to first useful message | 4 | 8 |
| Conversation legibility | 4 | 8 |
| Run and progress visibility | 2 | 8 |
| Bot collaboration UI | 3 | 2 |
| Visual polish | 4 | 8 |
| Trust and approvals | 9 | 4 |
| Settings simplicity | 3 | 7 |

The scores describe the build reviewed, not the product vision. Grok Bot's advantage is not more
controls; it is that the conversation never feels empty: the run status, tool rows, checklist, and
composer context answer “what is happening?” at a glance. Aerie's advantage is trust: it can show
the consequence of an action, which a single “Allow all” toggle cannot.

The work packages that raise these scores are in the
[usability improvement plan](usability-improvement-plan.md).

## Current comparison — 21 December 2026

Aerie's column is a provisional evidence-based re-score after the usability waves and the live
loopback walkthrough; Grok Bot is the September baseline and was not re-tested. ChatGPT and Claude
are external references from their public desktop/web products, not tested in this environment and
subject to change; they are hosted assistant UIs, not local multi-bot installations.

<table>
  <thead>
    <tr>
      <th align="left">Dimension</th>
      <th align="right">Aerie current (provisional)</th>
      <th align="right">Grok Bot (baseline)</th>
      <th align="right">ChatGPT desktop/web</th>
      <th align="right">Claude desktop/web</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td><strong>Structure / explainability</strong></td>
      <td align="right">9</td>
      <td align="right">6</td>
      <td align="right">7</td>
      <td align="right">7</td>
    </tr>
    <tr>
      <td colspan="5"><small>Can a person explain how the assistant reached an answer — who acted, which model or route answered, what tools ran, and why a policy or approval applies?</small></td>
    </tr>
    <tr>
      <td><strong>Time to first useful message</strong></td>
      <td align="right">9</td>
      <td align="right">8</td>
      <td align="right">9</td>
      <td align="right">9</td>
    </tr>
    <tr>
      <td colspan="5"><small>Steps from opening the app to a useful first question and answer — provider or model setup, visible model and cost context, and starter guidance.</small></td>
    </tr>
    <tr>
      <td><strong>Conversation legibility</strong></td>
      <td align="right">10</td>
      <td align="right">8</td>
      <td align="right">9</td>
      <td align="right">9</td>
    </tr>
    <tr>
      <td colspan="5"><small>How easily a person reads who said what and when — sender identity, timestamps, safe rich text or code or links or attachments, search, outline, title, export, and scroll navigation.</small></td>
    </tr>
    <tr>
      <td><strong>Run and progress visibility</strong></td>
      <td align="right">9</td>
      <td align="right">8</td>
      <td align="right">8</td>
      <td align="right">8</td>
    </tr>
    <tr>
      <td colspan="5"><small>Whether a running turn is visibly alive — streaming text, elapsed state, current step or tool, stop, failure wording, persisted run history, and read-only replay.</small></td>
    </tr>
    <tr>
      <td><strong>Bot collaboration UI</strong></td>
      <td align="right">9</td>
      <td align="right">2</td>
      <td align="right">4</td>
      <td align="right">4</td>
    </tr>
    <tr>
      <td colspan="5"><small>How well multi-bot and team work is surfaced — roles, handoffs, approvals, transparent bot-to-bot threads with complete readable history, members, invitations, grants, and per-person spend.</small></td>
    </tr>
    <tr>
      <td><strong>Visual polish</strong></td>
      <td align="right">10</td>
      <td align="right">8</td>
      <td align="right">9</td>
      <td align="right">9</td>
    </tr>
    <tr>
      <td colspan="5"><small>Whether the interface feels like one product — consistent tokens, typography, contrast, icons, chrome, density, restrained motion, and desktop or compact layouts.</small></td>
    </tr>
    <tr>
      <td><strong>Trust and approvals</strong></td>
      <td align="right">9</td>
      <td align="right">4</td>
      <td align="right">5</td>
      <td align="right">5</td>
    </tr>
    <tr>
      <td colspan="5"><small>Whether human decisions stay explicit and safe — permission scopes, human-owned approvals, auditability, local or air-gapped boundaries, and no bot approving its own work.</small></td>
    </tr>
    <tr>
      <td><strong>Settings simplicity</strong></td>
      <td align="right">9</td>
      <td align="right">7</td>
      <td align="right">8</td>
      <td align="right">8</td>
    </tr>
    <tr>
      <td colspan="5"><small>How quickly everyday configuration is found and changed — goal-based groups, search, provider shortcut, remembered contexts, local-first defaults, and team or role setup.</small></td>
    </tr>
  </tbody>
</table>

After the lead-polish and collaboration pass Aerie leads on seven dimensions and ties
time-to-first-useful-message on a connected profile; on an air-gapped installation it leads there
too because the local loopback presets are listed first and no hosted account is needed. The
remaining hosted advantage is that creating an account is faster than installing a local model,
which is inherent to the offline product. Aerie's product difference is explicit local trust and
approvals, persisted run trace and replay, provider choice including air-gapped models,
per-conversation Markdown export, multi-bot/team roles, and transparent bot-to-bot collaboration
whose complete stored history is readable in Context → Messages (sender, recipient, role, kind,
origin, delivery state, and routing supervisor). ChatGPT and Claude remain excellent mature hosted
chat UIs; neither is a local installation with a human approval gate and audit chain built into the
conversation.

## Resolved questions

- **A conversation belongs to a bot by default.** Project association is optional attribution for
  people who use projects; a person who does not organize work into projects is not asked to create
  one before they can talk to a bot.
- **The “New bot” capture was a withdrawn finding.** The first capture showed **New bot** and the
  solo “One planner” sentence together; a clean solo profile does not. The finding was withdrawn
  from the P1 table rather than kept as a reproduced defect, and no column change is needed.
- **A password is not required at first run on the local desktop.** The platform key store holds
  the installation key, so the local wizard creates the owner without a password gate. The
  separate account and API-key boundary remains for the command line and remote clients.
- **Bot-to-bot collaboration is allowed and transparent.** A person can read every stored message
  of a bot thread in **Context → Messages** and open it from a transcript row. The history is the
  complete stored thread rather than a recent sample; every row names its sender, recipient, role,
  kind, origin, delivery state, and routing supervisor. A reply is composed as the person, and the
  hub's permission gate still governs bot-to-bot sends.

## Walkthrough — 21 December 2026

A fresh-profile walkthrough under Xvfb at 1180x800, 720x800, and 1440x900 completed the first-run
flow through Finish and inspected the empty conversation, Settings Models in desktop and compact
layouts, and the main shell at all three sizes. It found and fixed layout defects in the option
cards, Settings sticky bar placement, Context tab truncation, composer bottom clipping, custom title
bar alignment, owner-step key wording, and the compact attach-path field. The full record is in the
[usability improvement plan](usability-improvement-plan.md#walkthrough-record--21-december-2026).
A live provider call was not made in the first walkthrough; streaming and replay were covered by
tests then. The 21 December follow-up walkthrough ran a loopback OpenAI-compatible mock provider
through streaming, run history, read-only replay, Settings persistence across a restart, compact
720 search, and Manage Team CSV export; the record and provisional re-score are in the plan's
[follow-up closure](usability-improvement-plan.md#follow-up-closure-and-re-score--21-december-2026).
