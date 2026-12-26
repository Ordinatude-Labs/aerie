# Hub view

Status: partly built. The native 2D map, software 3D orbit, and the cost/context overlay are in the
window, and recent mailbox traffic is drawn as travelling dots from the window's loopback read. An
optional OpenGL orbit window is feature-gated and built separately. The full event-driven trace
remains. The concept is in
[hub-orbit.html](../architecture/assets/hub-orbit.html), with stills
[2D](../architecture/assets/hub-orbit-2d.png) and [3D](../architecture/assets/hub-orbit-3d.png).

## The idea

The rest of the window is a conversation with one bot. The hub view is the opposite angle: the whole
installation at once, as a place. The hub is the centre; the bots, machines, and clients are around
it; messages travel between them; the inspector shows the selected bot’s last two commands and decisions.
Picking a node keeps the chat and draft intact. Only Open conversation switches bots.
Run status comes from active calls. Computer status describes the host separately.

The default is a **2D map**. It is cheap, legible, keyboard-friendly, and reads on any desk. **3D
orbit** is an opt-in mode for the whole team: the same nodes in depth, with drag-to-orbit and
scroll-to-zoom. Nothing allocates a graphics context until the person asks for 3D, and the view stops
when it is hidden. A local model can keep the GPU.

## Modes

| Mode | What it is | Cost |
|---|---|---|
| **2D map** | A flat constellation: hub in the centre, bots in an inner ring, machines and clients outside. Cards under each bot, edges between the nodes, message dots along the edges. | No GPU context. Static when idle. 30 fps only while a live turn moves something. |
| **3D orbit** | The same graph in depth. Drag to circle the hub; scroll to zoom; click a bot to select it. Depth dims and shrinks the far nodes. | Renderer is created on the first toggle, stopped on the way back to 2D, and paused when the window is hidden. |
| **Terminals** | Inspect the latest action and decision in the selected bot panel. | No extra data call. |
| **Motion** | Message dots, a slow orbit, and the live pulse. Motion off freezes all three. | One switch; Settings → Work → Window stores Reduce motion across restarts and a fresh profile follows the platform preference. When Reduce motion is on, the local switch is locked to `Motion off`. |

## What is drawn

A **node** is a bot, a machine, a client, or the hub. A bot node carries its artwork, name, role,
state, and colour. A machine or client is a small hexagon with a name and a state. The hub is a
glowing core with orbit rings and its loopback address.

An **edge** is a connection from the hub to a node. A **message** is a glowing dot travelling along a
curve; it carries the sender's colour. A **terminal** is a small glass card under a bot:

```
bash · implementer
$ cargo test -p hub
12 passed · 0 failed
────────────────────
$ git diff --stat
```

The selected bot opens the full card and an inspector: current task, model, last commands, message
count, and **Open conversation**. The inspector is the bridge back to the conversation; the map is
read-only.

The **hub** is not a control surface. It shows the address, the number of connected clients, and the
fact that the audit chain is live. A click on the hub opens Settings → Installation.

## Data and refresh

| What | Source | Refresh |
|---|---|---|
| Bots, names, roles, colours, models | the bot list the window already reads | on open and on a bot change |
| Machines and connected clients | the window's machine read, plus the session registry | 2 s while the view is open |
| Message arcs | the mailbox for the selected squad, plus the live event stream when it exists | event-driven |
| Commands | the transcript for the selected bot, and `/window/trace` `tool.started` / `tool.finished` events for other bots | event-driven; a 400 ms poll is the fallback |
| Current task | the board task owned by the bot, or the last prompt | on a board or transcript change |
| Run state | the run-event stream (`/window/trace`), with `/window/audit` as the fallback | event-driven |

The hub's `GET /window/trace?since=<id>` carries `run.started`, `model.asked`, `model.delta`,
`tool.started`, `tool.finished`, `run.finished`, `run.failed`, and `run.cancelled`, with a clipped
action, no result text, and a bounded redacted delta for streamed model text. That is enough for the
terminal and the trace to show the action and live answer while a run is active. The simple
non-tool desktop turn streams provider deltas into the same feed when the provider answers SSE; a
plain JSON provider emits no deltas. The older `/window/audit` rows remain the fallback; they carry
the tool, risk, and decision but not the action. `GET /window/trace?run=<run_id>` replays one run's
persisted `run_events` rows oldest first without running a tool or asking an approval; it reads
rows only. `GET /window/trace/runs?limit=<n>` lists recent stored runs grouped by `run_id` newest
first for the Context RUN panel's read-only replay picker. Stored run events are pruned by the
minute sweep: finished runs older than 30 days go first, the table is capped at 20,000 rows, and
active or last-hour runs are kept for replay. The terminal must not invent a command.

## Performance and the GPU

The hub view must not become the reason a laptop cannot run a local model.

- **No context at startup.** The window starts in 2D. A GL context, framebuffer, or shader
  compilation happens only when the person asks for the GL backdrop, and never in a default build.
- **Stop when not visible.** Switching to 2D, closing the view, hiding the window, or locking the
  session stops the frame loop and releases the surface.
- **30 fps cap, not 60.** The scene is a map, not a game. A 30 fps cap halves the cost and is enough
  for orbit and message dots.
- **Idle is idle.** With motion off and no live turn, nothing renders; a screen reader or a static
  screenshot is enough.
- **Node budget.** Five bots and ten clients are ordinary. Beyond about 40 nodes, collapse roles into
  clusters; beyond 100, switch to the 2D map and say why.
- **Two implementations, one scene.**
  1. **Software projection (recommended first).** Compute the camera and project the nodes in Rust;
     draw them with Slint primitives (a node is an image and a label, an edge is a thin rotated
     rectangle, a card is a rectangle). No new graphics dependency, no GL context, and the same code
     serves 2D and a convincing orbit. It is the shipping plan for the first slice.
  2. **Optional GL backend.** Feature-gated `wgpu`/`glutin` offscreen render into a texture, copied
     to a Slint image. It buys shaders and many more nodes, but it adds system GL/EGL dependencies
     and a large supply-chain surface. It stays behind a cargo feature and a runtime probe; a
     failed device falls back to 2D with a sentence.

  The concept is drawn with the software approach to prove the interaction and to keep the promise
  that Aerie does not tax the GPU by simply being open.

  **The GL slice, as built:** `crates/orbit` is a separate `aerie-orbit` binary behind
  `--features gl`. It opens one OpenGL window with the same `/window/scene` the broadcast reads,
  uses glutin + glow, projects the same hub-and-bots scene, and supports drag-to-orbit,
  wheel-to-zoom, and Escape to close. The desktop's 3D mode gains a **GL orbit** button that starts
  the binary beside it when the build contains it; the desktop passes the per-launch window secret
  to the child in `AERIE_OWNER_SECRET` (never on the command line) and the orbit sends it as
  `x-aerie-owner-secret` on the scene read (ADR 0069). A build without the feature says so in the
  status line. The software 3D view remains the default and is unaffected.

  ```bash
  cargo build -p aerie-orbit --features gl
  ```

  Started by hand against a hub without a window secret the scene read is refused; run it from
  the desktop's **GL orbit** action or set `AERIE_OWNER_SECRET` from a desktop-started hub
  (broadcast-token support is not implemented in `aerie-orbit`).

  The first GL slice draws the constellation, not the labels and terminal cards; those stay in the
  desktop's software view. The screenshot is [here](../architecture/assets/hub-orbit-gl.png).

  **The texture slice, as built:** the desktop can now render the frame in-process behind a cargo
  feature, `gl-orbit` (`cargo build -p aerie-desktop --features gl-orbit`). `crates/orbit` is a
  library and its binary; the library's offscreen renderer makes a surfaceless context with glutin
  on EGL, draws the same nodes and edges into a 512-pixel square texture, reads it back, and the
  window draws it as the map's backdrop with `slint::Image::from_rgba8`. The Slint labels, terminal
  cards, selection, focus, and inspector stay on top, and the software node bodies and edges are
  hidden while the frame is shown, so nothing is drawn twice. The frame covers `centre ± 1.5` scene
  units, which is the same geometry the labels use; a node's label cannot drift from its point.

  The feature is off by default, and a runtime probe means a machine without EGL gets one sentence
  and the software view. It renders no window and runs no loop: a frame is asked for only when the
  scene or the camera changed, so an idle map draws nothing and the 30 fps cap does not apply to it.
  A build without the feature keeps the separate-window button it had.

  What remains unverified on this branch: the desktop side has no test that compares the frame with
  the labels on a person's screen. The renderer's read-back and size are tested, and the feature
  compiles and its context starts under Mesa here, but the visual check on a real GPU and the
  Windows/macOS path are still to do.

## Interaction

- **2D:** click a bot to select; the card and inspector open. Hover lifts the node and its edge.
- **3D:** drag to orbit, wheel/pinch to zoom, click a bot to select. A small “drag to orbit” hint
  sits in the status line; it disappears after the first drag.
- **Keyboard:** Tab reaches each node; Enter selects; arrows orbit in 3D; `+`/`-` zoom; Escape closes
  the inspector. Focus is visible.
- **Terminals:** “selected” is the default in 3D; “all” is one click, and it is remembered for the
  session.
- **Reduced motion:** the stars, message dots, and slow orbit stop; selection and depth remain.

## What a person can and cannot do

The view is read-only. It can select a bot, open its conversation, open its computer, and open
Settings. It cannot send a message, approve a command, start a container, or change a model. An
action belongs in the conversation, where the consequences and the approval card are.

## First slice

1. A **Hub** entry beside Settings; hidden while the wizard is open.
2. The 2D map with bots, hub, machines, and selected-bot terminals.
3. Live message dots from the mailbox/audit rows; no invented traffic.
4. Click a bot to open its conversation; a **3D orbit** toggle that is present but says
   “coming in the 3D slice” until the renderer lands.
5. Performance guard: no frame loop when the view is closed or idle.

The 3D slice adds the orbit camera, the depth styling, and the terminal toggle. The GL backend, if
it is wanted, is a third slice behind a feature flag.

## Acceptance criteria

- Opening the hub view in 2D starts no GL context and no continuous redraw when nothing is live.
- A machine with a busy local model can open the 2D view without a measurable frame-time change.
- 3D is opt-in; leaving it releases the renderer, and a failed device falls back to 2D with a
  sentence.
- A bot's terminal shows only a recorded command and its decision; no command is synthesised from a
  role or a colour.
- The inspector opens the selected bot's conversation; no write path is added.
- Five bots and ten clients hold 30 fps on the reference laptop; the map degrades to clusters before
  it drops below 20 fps.
- Every node has a keyboard focus and a text label; urgency and state are words, not only colour.

## Cost and context on the map

Every bot node carries the same three numbers as its run: **context**, **cost**, and **elapsed**.

```text
ctx 14.2k · $0.03 · 42s
```

- Before a reply, context is the estimate from `aerie_store::context`; after, it is the
  provider-reported input. The badge says `est` while the run is in flight.
- Cost is the reported cost, or `unpriced`. It is never invented from a model name.
- The node ring is context against the model window; at 90 % it warns, and only an actual refusal is
  an error.
- In 3D the badge is a billboard that dims with depth and disappears below the legibility threshold;
  the inspector holds the full numbers.
- The selected bot's inspector shows input/output tokens, the hourly cost, the run cost, the model,
  and the context window.
- The terminal header repeats the compact three; the body stays commands and results.

Both modes carry an hourly strip:

```text
HOUR  18 calls · 142k in / 61k out · $0.42 · 3 running · 1 approval
```

A **cost overlay** switch hides it for a clean map. It is the same query as the manager dashboard's
KPI card; see [management-dashboard.md](management-dashboard.md).

## Broadcast

The same scene can be rendered as a read-only live stream for Plex, an IPTV app, a smart TV, or a
tablet. The transport choice is in [hub-broadcast.md](hub-broadcast.md): LL-HLS for the universal
stream, and an HDHomeRun-compatible MPEG-TS endpoint for Plex Live TV. The broadcast is a fixed
director's cut, not the interactive orbit.

## Open questions

- Is a client a machine or a person's device? The map should not imply that a person is a process.
- Does the hub view belong to the installation or to a squad? A team view is narrower and might be
  the better default.
- Should the 3D camera remember a position per bot, or always return to the whole team?
- Is a true GL context worth the dependency, given the software projection already meets the visual
  brief? Measure the first slice before deciding.
