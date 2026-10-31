# Desktop containers

Status: draft.

An agent can start a rootless Linux desktop container for GUI work. The container runs headless until the owner takes over. Control is exclusive at all times.

Parent: [docs/README.md](../README.md).

## Design source

- [7.29 Linux desktop containers and user takeover](../plan/implementation-plan.md#729-linux-desktop-containers-and-user-takeover)

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.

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
