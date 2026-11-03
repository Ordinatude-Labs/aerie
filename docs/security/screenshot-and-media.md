# Screenshots and media

Status: screenshots, clipboard, input injection, audio, and video are built and proved; the
visible indicator and the consent confirmation are the remaining Phase 4 work, and the owner
decided on 2026-11-02 that a running capture shows a banner in the interface and a line on the
terminal.

Capture is visible and audited. A capture that holds sensitive data is quarantined and the owner decides to delete it or keep it. Audio, video, clipboard, and input events are off by default.

Parent: [docs/README.md](../README.md).

## Design source

- [7.12 Screenshot capability](../plan/implementation-plan.md#712-screenshot-capability)
- [7.24 Audio, video, clipboard, and input events](../plan/implementation-plan.md#724-audio-video-clipboard-and-input-events)

## Retention

A capture is not kept. The frame goes to the model for the turn that asked for it and is
discarded when that turn ends. Keeping one is an explicit act by the owner, and it has
three properties:

| Property | Value | Why |
|---|---|---|
| Storage | Sealed with a key derived from this machine's identity | A plain file in a working directory is readable by the next job, and by any copy of it |
| Expiry | 24 hours, then deleted | A kept frame has no owner after the task that needed it |
| Audit | One row naming the capture, its size, and its hash | The row proves it existed without becoming a copy of it |

The default is the control. A screenshot holds whatever happened to be on the screen, and
nothing in the pipeline knows what that was, so the safe rule is the one that keeps
nothing. See [threat-model.md, Decisions](threat-model.md#decisions).

## What is built

| Part | State |
|---|---|
| `Capture` trait and PNG encoding | `crates/agent/src/capture.rs`, 5 unit tests |
| X11 backend | Reads the root window over the X protocol with `x11rb`, no utility and no `unsafe`. Proved under Xvfb by `scripts/capture-check.sh`, which the gate runs |
| `aerie-agent capture` | Reads one frame, prints its hash, size, and dimensions, and writes one audit row (`capture.discarded` or `capture.taken`) that never holds a pixel. `--keep` seals it |
| Nothing kept by default | The frame is encoded, hashed, and dropped |
| `--keep` | Seals one frame into `<data-dir>/captures` as `<sha256>.sealed`, mode `0600`, and prunes anything older than 24 hours on each run |
| `aerie-agent capture --show <sha256>` | Opens one sealed frame and writes the PNG to standard output or `--out`, with an audit row `capture.exported` that names the frame |
| Wayland backend | The desktop portal, `org.freedesktop.portal.Screenshot`, over D-Bus with `zbus`. The session decides the backend — `WAYLAND_DISPLAY`, not `DISPLAY` — because Xwayland's root holds the X11 clients only. The portal's file is read, hashed, and deleted. A window identifier is refused on Wayland; `--window active` shows the portal's own picker |
| `--window <id>` or `--window active` | Reads one window instead of the screen. `active` asks the window manager, and a display without one refuses with the reason rather than capturing the root and calling it focused |
| `--sensitive` | Quarantines the frame instead of keeping it: sealed into `<data-dir>/captures/quarantine`, deleted after fifteen minutes, audited as `capture.quarantined` |
| `capture --purge` | Removes every quarantined frame now and audits `capture.purged` with the count |
| `aerie-agent video --seconds N --fps F` | Records up to ten minutes at up to fifteen frames a second as one AVI with an MJPEG stream, sealed when `--keep` is given, for seven days in `<data-dir>/media`. Off unless `clients.video` is set. The audit row holds the duration, the rate, the frame count, the size, and the hash. `video --show <sha256>` opens one and audits `video.exported` |
| `aerie-agent audio --seconds N` | Records up to ten minutes from the machine's sound server through `parec` or `pw-record`, wraps the PCM in a 16 kHz mono WAV, and seals it when `--keep` is given, for seven days in `<data-dir>/media`. Off unless `clients.audio` is set. The audit row holds the duration, the size, and the hash. `audio --show <sha256>` opens one and audits `audio.exported` |
| `aerie-agent clipboard` | Reads the `CLIPBOARD` selection as `UTF8_STRING` with a five-second deadline and a 1 MiB cap, or owns it from standard input for `--seconds`. Off unless `clients.clipboard` is set. The audit row holds the size, the hash, and whether the text looked sensitive — never the text |
| `aerie-agent input --text\|--key\|--click` | Sends input through XTEST. Off unless `clients.input` is set. One audit row per action with a summary — how many characters, which key name, which position — and never the characters. There is no observation path: this module cannot read the keyboard |
| Sensitive clipboard text | A text that looks like a private key, a provider token, a long hex value, or a long base64-shaped value is refused unless `--allow-sensitive` is passed, and the refusal is audited. The check is a shape and not a guarantee, which the page says rather than implying a scan |
| Wayland | Built over the portal. Proved against a fake portal on a private session bus by `scripts/portal-check.sh`, which the gate runs. Not proved against a real compositor: no Wayland session exists on a build host |

## Encryption at rest, and the key that is used

The decision said "encrypted with the store key". That key was the wrong one and there is no
way to use it: after 7.49.72 an agent holds no `master.key`, and the store key is the fleet's
secret rather than the machine's.

A kept frame is sealed with AES-256-GCM under a key derived by HKDF-SHA256 from **this
machine's own identity secret**, bound to the machine identifier. That secret is the one key an
agent holds and the thing that already says who the machine is, so:

- A copy of the captures directory on its own opens nothing.
- One machine's key does not open another machine's frames, because the derivation is bound to
  the identifier.
- The frame is opened on the machine that took it, which is where it has to be read anyway.
  `aerie-agent capture --show` is the only path back, and it writes an audit row.
- A frame written by an older build as a plaintext `.png` is pruned with the sealed ones and is
  refused by name when opened: it is not silently treated as a sealed file.

Row 103 recorded the plaintext deviation while it existed. Row 105 records the key decision
that replaced it, so a reader does not assume a fleet-wide key that was deliberately not
brought back.

## Open items

- Audio consent beyond the command. The plan asks for a visible recording indicator and a
  confirmation about the consent of anyone else recorded. A recording here is one command with a
  duration, so the act is explicit; the indicator and the confirmation are the interface's. The
  owner decided on 2026-11-02 that a running capture shows a banner in the interface and a line on
  the terminal, so this is now work rather than an open question. The recorder is also an external
  program, which is the one place this agent does not speak a protocol itself: a sound server has
  no wire format an agent can join, and the alternative is a C binding in a binary whose job is to
  be small.
- Video on a Wayland session through the portal. The recorder takes its frames from the same
  backend as a screenshot, so a portal frame rate is whatever the portal answers; the proof of a
  recording is an X11 one and this page says so.
- A recording indicator and a consent confirmation for audio and video. The plan asks for a visible
  indicator. The owner decided on 2026-11-02: a banner in the interface while any capture, audio, or
  video job runs, plus the terminal line the command already prints. The banner is not built.
- Clipboard quarantine for a secret. A match is refused and audited; it is not moved into the
  sealed quarantine directory that a screenshot uses, because the person who copied it is still
  holding it in the window it came from.
- A Wayland capture on a real compositor. The portal call, the answer, and the file removal
  are proved against a fake portal on a private session bus; the compositor half needs a
  Wayland host this build environment does not have.
- A window capture on Wayland by identifier: the portal has no such call, so `--window active`
  and the compositor's own picker are the substitute.
- Sealing the frame to the hub instead of to the machine: that needs a transfer path, and the
  file tool is the one that exists.
- Holding a sensitive frame until a task ends. `capture` is a command and has no task, so the
  hold is a fifteen-minute life plus an explicit purge. A frame that a job takes would need the
  job to own the quarantine.
- A window-only capture, and a quarantine path for a frame that holds a secret.
- Sending a kept frame to the hub, which is what makes the encrypted case real.
