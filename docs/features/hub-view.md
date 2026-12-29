# Hub view

The native desktop includes a 2D map, a software 3D orbit and an optional OpenGL backdrop.
Open **Hub** to inspect the installation. **Back to chat** keeps the conversation you left.
Only **Open conversation** changes the chat target. You can inspect any squad. A bot outside
the current chat squad stays read-only until you switch squads in chat.

## Use the dashboard

- Choose **3D** and drag to orbit. Scroll to zoom. Pick a glyph or use Tab and Enter.
  The nearest centre wins when targets overlap. Crowded labels collapse. The selected
  bot keeps its label and its inspector shows the newest recorded command first.
- Choose **Focus** to centre the selected node on wide windows. **Follow** tracks the
  latest actor and prioritises pending approvals. Manual selection ends Follow.
  Reduce motion makes camera changes immediate and leaves a static direction arrow.
- Choose a squad to see its members. **All squads** restores the full roster. This filter
  changes the map only. The activity strip and usage totals cover the installation.
- Choose a stored run to leave Live and clear the squad filter. Step, drag the timeline,
  or press Play. Playback advances one event at a time. The strip shows elapsed run time.
  Consecutive text deltas for the same actor and run count as one step. Replay hides live
  usage and traffic. It never sends a prompt, executes a tool or answers an approval.
  Choose **Live** to return. Reopen Hub to refresh the list of 30 recent runs.
- **Wallboard** fills the screen and hides the inspector, terminal, chat and controls.
  It shows names, activity metadata and any visible usage. Use **Exit wallboard** to
  restore the previous window mode. Review those details before sharing a display.

See the [hub-orbit.html](../architecture/assets/hub-orbit.html), with stills
[2D](../architecture/assets/hub-orbit-2d.png) and [3D](../architecture/assets/hub-orbit-3d.png).

## The idea

The rest of the window is a conversation with one bot. The hub view is the opposite angle: the whole
installation at once, as a place. The hub sits at the centre. Bots, machines and clients surround it.
Messages travel between them. Select a bot to inspect its work.

The default is a **2D map**. It is cheap, legible, keyboard-friendly, and reads on any desk. **3D
orbit** is an opt-in mode for the whole team: the same nodes in depth, with drag-to-orbit and
scroll-to-zoom. The optional renderer starts only when you request GL. A local model can keep the GPU.

## Data and refresh

| What | Source | Refresh |
|---|---|---|
| Full roster and history picker | Bot list and stored runs | On open |
| Machines and clients | Desktop machine list | When the window updates it |
| Directional trails | Recent mailbox records with known endpoints | Every two seconds while open |
| Run state and approvals | Live trace and pending privilege requests | Every two seconds while open |
| Commands | Local transcripts and recorded tool actions | On repaint |
| Usage | Manager ledger, when enabled | Every five seconds while open |

The bot state describes its work. The inspector lists computer state separately.
A dot travels once along each recent route. A blocked destination or a pending approval
holds a marker on the route until the message ages out or the state changes.
Mailbox records do not identify a stored run. Replay therefore uses recorded trace events
alone and does not guess at handoffs. The map discards mailbox bodies and model text.

The hub's `GET /window/trace?since=<id>` carries `run.started`, `model.asked`, `model.delta`,
`tool.started`, `tool.finished`, `run.finished`, `run.failed`, and `run.cancelled`, with a clipped
action, no result text, and a bounded redacted delta for streamed model text. `GET /window/trace?run=<run_id>` replays one run's
persisted `run_events` rows oldest first without running a tool or asking an approval; it reads
rows only. `GET /window/trace/runs?limit=<n>` lists recent stored runs grouped by `run_id` newest
first for the Context RUN panel's read-only replay picker. Stored run events are pruned by the
minute sweep: finished runs older than 30 days go first, the table is capped at 20,000 rows, and
active or last-hour runs are kept for replay. The terminal must not invent a command.

## Performance targets and the GPU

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
  the binary beside it when the build contains it; a build without the feature says so in the
  status line. The software 3D view remains the default and is unaffected.

  ```bash
  cargo build -p aerie-orbit --features gl
  ```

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
  While a frame renders, a single pending slot retains the latest camera position.
  Closing Hub or switching to 2D releases the worker and ignores late frames.
  A build without the feature keeps the separate-window button it had.

  What remains unverified on this branch: the desktop side has no test that compares the frame with
  the labels on a person's screen. The renderer's read-back and size are tested, and the feature
  compiles and its context starts under Mesa here, but the visual check on a real GPU and the
  Windows/macOS path are still to do.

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

When the manager ledger is available, blue shows the bot's share of active input tokens.
Gold shows its share of priced hourly spend. A missing or zero total draws no arc.
The usage feed supplies no model context limit, so the blue arc cannot indicate how
close a bot is to that limit. The inspector retains the compact numbers when space is tight.
The hourly strip uses the same ledger as the [management dashboard](management-dashboard.md).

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
