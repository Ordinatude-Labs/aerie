# Screenshots and media

Status: draft.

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
| Storage | Encrypted with the store key | A plain file in a working directory is readable by the next job |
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
| `aerie-agent capture` | Reads one frame, prints its hash, size, and dimensions, and writes one audit row (`capture.discarded` or `capture.taken`) that never holds a pixel. `--keep` writes it, mode `0600` |
| Nothing kept by default | The frame is encoded, hashed, and dropped |
| `--keep` | Writes one PNG into `<data-dir>/captures` with mode `0600`, prunes anything older than 24 hours on each run |
| Wayland | Not built. The command refuses with the reason instead of returning a black frame |

## One deviation from the decision, and why

The decision said a kept capture is encrypted with the store key for 24 hours. It is not: a
kept frame is plaintext in a `0700` data directory, readable by its owner only, and deleted
after a day.

The reason is the approval change in 7.49.72. An agent no longer holds `master.key`, so it has
no store key to encrypt with. The encrypted place for a capture is the hub's store, and the way
to put a frame there is the file tool, which is an explicit act by the owner.

The alternative was to keep a copy of the store key on every agent again, which is the finding
that 7.49.72 removed. Between a plaintext file with a one-day life on the machine that already
saw the screen, and a fleet-wide key to encrypt it, the plaintext file is the smaller risk. Row
103 records the choice so the next reader does not assume encryption that is not there.

## Open items

- The Wayland backend, which needs a portal over D-Bus and a session that has one.
- A window-only capture, and a quarantine path for a frame that holds a secret.
- Sending a kept frame to the hub, which is what makes the encrypted case real.
