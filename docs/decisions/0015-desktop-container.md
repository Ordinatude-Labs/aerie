# The desktop container

Status: accepted. Stage one (the plan), stage two (the session record), and the
lifecycle of a session are built.

## The problem

A job container is a short-lived process with no network, no home, and one writable
directory. A *desktop* is the opposite shape: it stays up, owns a display, and is watched by a
person. Reusing the job container for it would quietly undo three of the properties that make
a job container safe — the process is expected to end, the surface is not observed, and the
only output is a stream of bytes.

## The decision

A desktop is a **separate, opt-in container** on the agent, and it is off unless an operator
names an image:

- `containers.desktop_image` names it, and the image must also be on `containers.images`. An
  allowlist for jobs is not an allowlist for a desktop: an operator who allowed `alpine` for a
  build has not thereby agreed to a full desktop being started on the machine.
- The desktop owns an X display claimed by a lock file under `desktops/`, so two sessions on one
  machine do not fight over `:99`.
- The runtime is the same one container jobs use, resolved the same way, so an operator does not
  learn a second configuration.

### The surface: RFB, marshalled over the session that already exists

The display is carried as RFB and it is **never exposed**. Three invariants, and everything else
follows from them:

1. **No new listener on the agent.** The agent dials the hub and has no inbound port; the
   framebuffer rides the existing mutually-authenticated agent WebSocket, the one jobs and
   terminals already use. The VNC server inside the container listens on that container's
   loopback only, with no VNC password, because nothing but the agent can reach it.
2. **No RFB authentication anywhere.** The protocol's 8-bit DES challenge is broken and there is
   nothing to gain from using it. The browser authenticates with an API key over TLS to the hub;
   the hub is the only party that speaks to the agent. The weak handshake does not exist in this
   design because the handshake does not happen.
3. **Input is a separate grant from view.** This is the part that has no clever fix. The policy
   classifier works on an argument vector, and keystrokes arriving as RFB events have no argv, so
   they pass *around* the gate rather than through it. Rather than pretend otherwise: viewing
   needs one capability, driving needs a stronger one with a time window, and the session is
   bounded by its grant — maximum duration, idle timeout, one viewer, killed on revocation.

The browser connection is a WebSocket, which is **not** covered by the same-origin policy, so the
hub checks `Origin` and takes the token in a header, never a query string: a token in a URL lands
in logs, history, and `Referer`. Tokens are short-lived, single-use, and bound to one machine and
one session.

### Clipboard and file transfer are needed, and they are not RFB extensions

Copy and paste both ways, and drag-and-drop of files into the session, are part of a usable
desktop. The RFB extensions that implement them are the wrong way to get them: an RFB clipboard
message and an RFB file-transfer request are bytes on the same stream as pixels, so they have no
argv, no path the guard can check, no size the policy can bound, and no record afterwards. They
would be the second way around the policy engine, and unlike input — which at least has a grant
and a session bound — they would be silent.

So they are **side channels through the hub**, and the policy engine stays in the path:

- **Clipboard** is text only, capped at 64 KiB, in both directions. No images, no HTML, no rich
  formats: a format is a parser, and a parser is a place to hide.
- **A paste is a message, not bytes.** It travels as `ClientCutText` — type, padding, length, and Latin-1
  text — and it goes through the agent's input path, so a view-only session refuses it exactly as it
  refuses a keystroke. Text outside Latin-1 and text over 64 KiB are refused with the reason, because a
  truncation the operator did not choose is worse than a refusal they can see.
- **A paste is allowed even when it looks like a secret.** The local clipboard refuses a secret
  shape, and that refusal is right for a job that has no reason to hold one; it is wrong here,
  because pasting a password into a session is what a clipboard is *for*. So the desktop path
  does not refuse it — it records it: the transfer row carries the shape that matched, so a
  pasted credential is visible afterwards rather than blocked or silent. The protection is the
  session grant and the record, not a heuristic that would be fought by every user who needs
  the feature.
- **File transfer** is the existing file tool, not a new protocol. A drop is an upload to the hub
  that the hub writes into the session's own workspace slice through the agent's `fs.write` path,
  so the path roots, the size caps, and the risk class all apply. A download is the same path in
  reverse, and the operator names the file. There is no "the desktop can read the machine" mode.
- **Both are recorded.** A paste and a drop are entries in `desktop_transfers`: which session,
  which direction, the size, the hash of the bytes, and the name for a file. The session row says
  who watched and whether they could type; this table says what crossed the boundary.

RFB extensions stay off. Not because the features are unwanted — they are wanted — but because
the protocol's version of them cannot be classified, and the classified version costs a channel
that already exists.

### View only is a filter on the client stream, not a closed stream

The first version of the session refused every byte a viewer sent. It was the simple reading of
"view only", and it made the mode useless: RFB is not a one-way stream. The client answers the
server's greeting with a protocol version, chooses a security type, says whether it wants a shared
desktop, and then sends `SetPixelFormat`, `SetEncodings`, and `FramebufferUpdateRequest` — and only
after that does the server send a pixel. A session that refuses all of it sits at the greeting for
ever.

So the agent reads the client stream and decides per message. Six types matter, and they divide
cleanly:

| Message | Type | View only |
|---|---|---|
| Protocol version, security type, shared flag | — (handshake) | relayed |
| `SetPixelFormat` | 0 | relayed |
| `SetEncodings` | 2 | relayed |
| `FramebufferUpdateRequest` | 3 | relayed |
| `KeyEvent` | 4 | **refused** |
| `PointerEvent` | 5 | **refused** |
| `ClientCutText` | 6 | **refused** (the hub clipboard is the only path) |

Everything else is refused, and a refusal of an *unplaceable* message is permanent for the session.
That last rule is the important one: the classifier finds message boundaries from the type, so a
type it does not know leaves it unable to say where the next message starts. It could skip a byte;
it cannot skip a message it cannot measure, and a `KeyEvent` hidden after one unknown byte would
then be read as payload. Losing the mapping is a failed session, not a skipped frame.

The filter is in the agent, not the hub, for the reason the whole policy engine is in the agent: a
hub bug, a forged hub message, or a browser that ignores its own view-only switch must not be able
to type into a machine. The browser's switch stays as a courtesy that stops the events being sent
at all; the agent's filter is the control.

Rejected: **WebRTC**. Better media behaviour, but DTLS, ICE, and TURN are a second security
surface to review for a feature that does not need sub-second latency. Rejected: **a raw VNC port
on the agent**, for the obvious reason.

## What is built

**Stage one, the plan.** `aerie-agent desktop [--json]` reports the runtime, the image, and the
display a session would use, and refuses with a reason when the image is unset, not on the
allowlist, or the machine has no runtime. It starts nothing.

**Stage two, the session record.** `desktop_sessions` holds one live session per machine — a
partial unique index, not a convention — with the machine, the image, the display, the viewer,
whether input was enabled, and why it ended. `desktop::open` refuses with the live session named
when one is already running, `close` keeps the first reason it was given, and `recent` is the
history an operator reads. Tests cover the refusal, the freed machine, and the froze reason.

**Stage three, the lifecycle.** A session is requested before the machine is asked, because the
ticket names it. The image and the display are the machine's facts, though: its configuration
names the image and its lock file claims the display, so the hub cannot know either. The machine
therefore reports both in `desktop.opened`, and the hub replaces the caller's guess with that
report. When the stream ends — the viewer leaving, the machine reporting an end, the machine never
answering, or the handshake failing — one path ends the row and writes one `desktop.closed` audit
row with the reason. `desktop::finish` reports whether this call ended the row, so two paths that
race cannot write two rows for one session. Before this, the row stayed live for ever after the
first viewer left and the machine refused every later desktop with `Busy`.

## The contract an image has to meet

The agent publishes `127.0.0.1:<5900 + display number>` and passes `-e DISPLAY=<display>`. An image
therefore has to start an RFB server on **port 5900** for the display it is given, listening on all
addresses inside the container. That is a property of the image, not of this argv, and images
differ: `consol/debian-xfce-vnc`, for one, serves display `:1` on **5901** and ignores the display it
is handed, so the agent's mapping points at nothing and the port proxy accepts a connection that
never answers (plan §7.49.100). A deployment therefore has to name an image that meets the contract,
and the contract is written down here because the failure is silent from the outside.

## Consequences

- A desktop cannot be started by accident: the configuration has to name an image, and the
  command that reports the plan starts nothing either.
- The framing between the browser and the agent is built: the agent starts the container on
  `DesktopOpen`, connects to its loopback VNC port, and streams the session over the existing
  channel. A stream that ends ends its record.
- A clipboard paste is a way to move a secret without ever typing it. It is **allowed** — the
  feature does not work otherwise — so the control is the record and the session grant, not a
  refusal. An operator can answer "was a credential pasted into that session, and when" from
  `desktop_transfers`; nobody can answer "was it the right one".
- The audit row for a session is the session: who watched, which machine, when it started and
  ended, and whether input was enabled. Keystroke logging is deliberately not part of it — it
  would be a worse artifact than the one it is meant to control.
- The job container's guarantees (no network, bounded memory, a kill that removes the container)
  have to be re-decided for a session that is expected to live: `--network none` cannot hold for
  a desktop that is meant to be used, so this is a place where the two container shapes diverge.
