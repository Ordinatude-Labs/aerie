# Desktop containers

Status: draft.

An agent can start a rootless Linux desktop container for GUI work. The container runs headless until the owner takes over. Control is exclusive at all times.

Parent: [docs/README.md](../README.md).

## Design source

- [7.29 Linux desktop containers and user takeover](../plan/implementation-plan.md#729-linux-desktop-containers-and-user-takeover)

## The lifecycle of a session

A session is one row in `desktop_sessions` and one stream. The row is written
first, because the ticket that opens the stream names it. At that point the row
holds the display the caller passed and an empty image, because neither is the
hub's to know.

The machine owns both. Its configuration names the image, and a lock file under
`desktops/` claims a display. When the agent starts the container it reports
`desktop.opened` with the image and the display, and the hub replaces the
caller's guess with that report. A row that never opened keeps its original
values, and its end says why it did not start. The hub waits at most
`DESKTOP_OPEN_TIMEOUT` (60 seconds) for that report.

A stream ends in one of four ways: the viewer leaves, the machine reports an end
with its own reason, the machine never answers, or the WebSocket handshake fails.
All four run the same path. `desktop::finish` ends the row in one conditional
update and reports whether this call ended it, so the `desktop.closed` audit row
is written exactly once. The audit row names the session, machine, viewer, image,
display, whether input was enabled, the start and end times, and the reason. It
carries no keystroke.

Before this, the row stayed live after the viewer left, and the machine refused
every later desktop with `Busy`.

## How the browser path is checked

`scripts/desktop-e2e.sh` proves that a container answers RFB and that the hub
route delivers the first RFB frame. `scripts/desktop-browser-e2e.sh` proves the
last step: a real Chromium window draws the picture.

The second script reuses the wiring in `scripts/lib-desktop-e2e.sh`. It starts
the hub, enrols an agent, opens a session, issues a ticket, and serves the real
interface with the Vite dev server. The dev server proxies `/admin/desktop` to
the hub, so the page keeps one origin and the browser sends that origin on the
WebSocket upgrade. Playwright then opens `/desktop/<session>`, enters the ticket,
and reads the canvas back. The check fails when the canvas is blank or holds one
colour. It writes a PNG screenshot and prints the path, the size, and the number
of distinct colours.

The session is opened with `--input`. The agent refuses every browser frame for a
view-only session, and the RFB handshake needs two client frames: a
`SetPixelFormat` and a `FramebufferUpdateRequest`. A view-only session therefore
never receives an update. The page stays in its default view-only mode, so it
sends no keystroke and no pointer event.
