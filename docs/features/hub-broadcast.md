# Hub broadcast

Status: first slice built. `aerie-broadcast` serves HDHomeRun discovery, one lineup channel, MPEG-TS for Plex, rewritten HLS playlists, and an XMLTV guide. It renders a fixed 2D map in software and starts ffmpeg only when a viewer connects. The Settings → Management card shows the TV token once, revokes it when the broadcast is turned off, selects LAN / tailnet or Public scope, and says that ffmpeg is optional and no process starts at launch.

The hub view is something a person opens. A **broadcast** is the same scene as a read-only live
stream that Plex, a smart TV, a tablet, or a browser can subscribe to. It is a director's cut of the
map: no orbit controls on the TV, no buttons, no writes. The interactive view stays in the desktop
window.

## Running the first slice

```
aerie-broadcast --hub http://127.0.0.1:8787 --listen 0.0.0.0:7090
```

The token comes from `AERIE_BROADCAST_TOKEN` (preferred) or `--token`. Enable the broadcast in
Settings → Management first; the card shows the token once. Choose the broadcast scope there: LAN /
tailnet is the default and Public is a separate explicit choice, loaded from the stored management
row and sent when enabling (or when changed while enabled). Turning the broadcast on starts no
process; this binary is optional. `aerie-broadcast` checks for an `ffmpeg` you install, reports its
version, and refuses stream requests with a sentence when it is missing. The process refuses to start
when the hub does not accept that token.

- `GET /discover.json`, `/lineup.json`, `/lineup_status.json` — the HDHomeRun documents Plex reads.
- `GET /auto/v1?token=...` — MPEG-TS, H.264 720p, one tuner. Requires ffmpeg.
- `GET /hls/index.m3u8?token=...` — HLS; segment URLs are rewritten with the same token. Requires ffmpeg.
- `GET /xmltv.xml` — one 24/7 channel.
- `GET /device.xml` — the UPnP device description SSDP points at.
- `GET /` — a browser player page that asks for the token and plays the HLS URL natively.
- `GET /health` — the process, the stored scope (`lan` or `public`), ffmpeg version or null, bot count, viewer count, and whether the token is still valid.

The hub's loopback `POST /window/broadcast/verify` answers `valid` and the stored `scope`, so the
broadcast's `/health` reflects the same scope the Settings card shows without a second management
read. The verify and rotate-claim routes and the `/window/scene` read are the explicit exception to
the window-secret route class (ADR 0069): they are loopback only, refuse a foreign `Origin`, and use
the broadcast token (in the body for verify/claim, in `x-aerie-broadcast-token` for the scene),
checked against the stored token. `/window/management` itself is a window route and needs the
window secret.

Every request checks the token against the hub, so turning the broadcast off revokes a running
process without restarting it. Discovery, the lineup, and the guide also return not-found while the
broadcast is off. No viewer means no encoder: MPEG-TS stops after the last client and the configured
linger, and HLS stops after the last playlist or segment request.

**Rotating the token.** Settings → Management → **Rotate token** mints a new value and revokes the
old one, with the new value shown once like an enable. The running `aerie-broadcast` keeps serving:
the first request whose token the hub refuses makes it claim the replacement on the loopback
`POST /window/broadcast/rotate-claim`, proving itself with the old token, and then verify and hold
the new one. Discovery, the lineup, and new streams carry the new token from then on; every other
copy of the old token stops working, which is the point of a rotation. The claim is one-shot and
expires after ten minutes, and a hub restart forgets an unclaimed rotation — the owner rotates
again. A process started with the old token also finds the claim on startup, so it does not need a
copy of the new value.

The first slice uses **one** ffmpeg encoder: it writes HLS segments, and the HDHomeRun
`/auto/v1` route tails those same segments as one continuous MPEG-TS stream. It does not start an
OpenGL context and does not link ffmpeg.

The scene comes from one loopback read, `GET /window/scene`, which carries bots and recent message
endpoints without bodies; the broadcast presents its token there in `x-aerie-broadcast-token`, while
the desktop's GL orbit child presents the window secret (ADR 0069). SSDP answers `M-SEARCH` and points at `/device.xml`; when port 1900 is
already owned, the listener logs a sentence and manual IP entry still works. Settings → Management
carries the broadcast address, saves it in the store, and **Check** reads `/health` for the bot
count, TV viewers, HLS state, and ffmpeg version. The address is also written into discovery and
the lineup.

## What a viewer should be able to do

- Open one stable URL and watch the hub, bots, messages, and terminals.
- Watch on a TV through Plex, an IPTV app, or a native HLS player.
- Watch on a tablet or browser at lower latency when that matters.
- Never control a bot, approve a command, or read a secret value from the stream.

## Native streams, honestly

A smart TV does not browse to an arbitrary video URL and play it without an app. The practical
"native" path is the **protocol the app or Plex client already plays**, and the player is Plex, an
IPTV app, VLC, or a browser.

| Output | Plex Live TV | Tizen / webOS | Android / Google TV | Apple TV | Roku | Browser / tablet | Typical latency | Use it? |
|---|---|---|---|---|---|---|---|---|
| **HLS / LL-HLS** (`.m3u8`) | Indirect: Plex clients can play HLS, but Live TV wants a tuner | Native HLS; needs an app to open the URL | ExoPlayer; yes | Native HLS | HLS; yes | Safari native, others through hls.js | 6–20 s; LL-HLS 2–5 s | **Yes, primary** |
| **MPEG-TS over HTTP** (HDHomeRun emulation) | **Yes, native tuner** | Not a generic TV format; via VLC/IP-TV app | Via VLC; not system player | No native | Via an app | VLC / IP-TV apps | 2–5 s | **Yes, for Plex** |
| **MPEG-DASH** (`.mpd`) | No | Not officially; HLS is the listed protocol | Yes, common | No | Limited | dash.js | 4–10 s | Optional; HLS covers it |
| **WebRTC** | No | No native | Some apps | No native | No native | Yes, browser/tablet | < 1 s | Optional, for low latency |
| **RTSP / RTP** | No | Some IP-TV apps; not system | Via VLC | No native | Via an app | VLC | 1–3 s | Optional, surveillance clients |
| **MJPEG over HTTP** | No | No | Via browser/app | No | No | Yes | < 1 s | Debug only; high bitrate |
| **RTMP** | No | No | No | No | No | No (ingest) | — | Contribution only |
| **SRT / NDI** | No | No | No | No | No | SRT player / NDI tools | — | Production only |

**The short answer:** serve **LL-HLS** as the universal stream, and serve **MPEG-TS through an
HDHomeRun-compatible endpoint** for Plex's native Live TV path. DASH and WebRTC are optional; RTMP,
SRT, and NDI are not viewer formats for this product.

## Plex

Plex Live TV & DVR does not accept an arbitrary M3U or HLS URL as a tuner. Its supported network
tuner is HDHomeRun. The reliable options are:

1. **Implement the HDHomeRun HTTP API ourselves** (recommended).
   - `GET /discover.json` — device id, friendly name, model, firmware, tuner count, base URL,
     lineup URL.
   - `GET /lineup_status.json` — progress and scan state.
   - `GET /lineup.json` — one channel, `Aerie Hub`, with its stream URL.
   - `GET /auto/v<channel>` or `/stream/<id>` — an MPEG-TS stream over HTTP.
   - Optionally `GET /xmltv.xml` — a 24/7 programme block so the guide has a name.
   Plex sees a network tuner, tunes the one channel, and plays MPEG-TS. A Plex Pass is required for
   Live TV & DVR.

2. **HLS + xTeVe/Threadfin** as a fallback. It emulates HDHomeRun in front of an M3U/HLS source.
   It works, but it is another process and another failure point. We should not require it if the
   tuner endpoint is small enough to implement.

Plex clients play MPEG-TS directly from a tuner; the server may transcode. Do not promise an HLS
"Plex channel" — that is not the native Live TV path.

## Smart TVs and tablets

- **HLS** is the common substrate. Tizen and webOS list HLS as their live format; Android/Google TV
  and Apple TV play it; Roku and browsers play it. The viewer still needs Plex, an IP-TV app, VLC,
  or a browser. A generic TV cannot "subscribe" to a URL by itself.
- **DASH** is viable on Android/Google TV, but not the safer choice for a mixed house.
- **WebRTC** is the low-latency choice for a tablet/browser, not a TV-native one.
- **RTSP** is for VLC or a surveillance-style client; not Plex and not a TV system player.
- **MJPEG** is a diagnostic view, not a television stream.

## The rendered scene

The broadcast renderer subscribes to the same hub event stream as the native hub view. It renders a
fixed camera, not an interactive one:

- **Overview** (default): the 2D hub map, 720p, 10–15 fps, H.264 + silent AAC. One encoder serves
  every viewer.
- **Focus** (optional): follows the bot that most recently acted. A TV cannot select a bot; the
  renderer chooses.
- **Orbit** (optional): a slow, fixed 3D orbit. Default off; 2D is more legible on a TV and cheaper.
- **Overlay**: the installation's name, live/offline state, the active bot and its last tool, and a
  clock. No prompt text, no result content, no secret values.
- **Command privacy**: default to the tool and decision (`run · allowed · R0`), not the raw argv.
  An operator stream may show a clipped action with explicit opt-in; a TV stream should not.

The stream is read-only. The viewer cannot click, approve, start a container, or change a model.

## Encoding and cost

The transport is cheap. The encoder is the cost.

- **HLS**: 1–2 second segments, fMP4 or MPEG-TS. LL-HLS parts at 0.5 s if the player supports it.
- **Encoder**: H.264 is the lowest common denominator for Plex, TVs, and browsers. Use `x264` at
  `ultrafast`/720p/10–15 fps, or the platform hardware encoder when it exists. One process, one
  encode, many viewers.
- **No GPU by default**: software H.264 keeps the local model's GPU free. The 3D scene is still
  software-projected; the broadcast does not start an OpenGL/wgpu context.
- **Idle stops**: no viewers, no segment, no encoder. A viewer count and a 30-second linger are
  enough.
- **Packaging**: a separate `aerie-broadcast` process is the clean first slice. It renders frames
  and pipes them to `ffmpeg` (or an embedded encoder) and serves HLS/MPEG-TS. The main desktop window
  does not gain a media dependency. If one binary is required, an embedded H.264 encoder is a
  licensing and supply-chain decision of its own.

## Licensing

ffmpeg is the right first pass **as an external program**:

- A default ffmpeg build is LGPL-2.1-or-later. Many distributed builds enable GPL components such as
  x264 and are therefore GPL. Aerie does not link ffmpeg, so the hub binary stays Apache-2.0; the
  user's ffmpeg is a separate program.
- Do not bundle an ffmpeg build in the first pass. Bundling raises the licence of that build, its
  source offer, and the H.264 patent position as distribution questions.
- `aerie-broadcast` should name the ffmpeg version and build flags it found and refuse with a
  sentence when it cannot encode. HLS and MPEG-TS are protocol work, not licensed code.
- H.264 encoding/decoding has patent pools independent of the software licence; a legal review is
  required before shipping an encoder, bundled or not.

## Manager control

The broadcast is off until a manager turns it on in **Settings → Management**. The same switch
governs the dashboard's use of the broadcast token; the two surfaces are independent but both are
off by default.

- **Off:** no `aerie-broadcast` process, no HLS listener, no HDHomeRun discovery, no tuner route, and
  every broadcast token is revoked. A Plex tuner or TV that retries gets not-found.
- **On:** a manager chooses LAN/tailnet or an explicit public scope, and a read-only token is
  generated and shown once. The encoder still starts only when a viewer connects.
- **A member cannot enable it.** In v1 the manager is the owner; in v2 it is a team administrator.
  The action is audited with the actor, scope, and token id.
- **Disabling is immediate.** The token is revoked, the listener closes, and the encoder stops after
  the current segment. The desktop hub and dashboard are unaffected.
- **The dashboard can be on while the stream is off**, and the reverse. Neither implies the other.
- **No auto-start.** Opening Aerie never spawns ffmpeg. The binary is optional; a missing ffmpeg is
  a sentence on the Management page, not a startup failure.

## Transport and access

- Serve on the LAN or Tailscale address, not the public internet by default.
- **A separate read-only token** for a TV or tablet: scoped to the stream and the guide, rotatable,
  never the hub API key. A token in the URL is acceptable for a LAN TV; prefer a signed path that
  can be revoked.
- The tuner discovery endpoint may be readable on the LAN; the stream URL still carries a token.
  Bind the broadcast listener to the same private interface as the hub.
- No CORS wildcard. HLS playlists and segments allow the origins that need them.
- Rate-limit connections per token; cap concurrent viewers; a TV left on must not exhaust the
  encoder or the hub.
- The stream never includes a secret value, a tool result, or a raw command by default.

## Acceptance criteria

- A Plex server can add the HDHomeRun-compatible tuner, see one channel, and play it as MPEG-TS with
  a Plex Pass.
- A tablet can open the LL-HLS URL and watch without an app-specific plugin.
- The broadcast shows the same bot states and tool decisions as the desktop hub view within two
  seconds, and never shows a step that did not happen.
- The stream is read-only; a viewer has no route to a write, an approval, or a secret.
- No viewers means no encoder and no segment writes. The default stream uses software rendering and
  no GPU context.
- A command's argv is hidden by default; the tool and decision are visible.
- The hub can revoke a TV token without restarting the hub.

## First slice

1. Event stream and a shared scene snapshot (already the hub view prerequisite).
2. `aerie-broadcast` rendering the 2D overview to raw frames; `ffmpeg` optional.
3. HLS output and an LL-HLS playlist.
4. HDHomeRun discovery/lineup/stream endpoints with one channel and a token.
5. XMLTV guide with one programme.
6. A read-only token in Settings → Broadcast, with a revoke action and a viewer count.

## Open questions

- Is a second channel (Focus, Orbit) worth the encoder cost, or is one director's cut enough?
- Does the Plex tuner need to answer SSDP/broadcast discovery, or is manual IP entry acceptable?
- Do we bundle an encoder, require `ffmpeg`, or ship a separate download? This is the main packaging
  decision.
- Does the stream show bot names and task titles to a TV in a shared room, or only counts and
  states? Default to the safer overlay.
- Is a TV stream a feature of the hub or a separate local service? The former is simpler to secure;
  the latter keeps the media dependency out of the hub binary.
