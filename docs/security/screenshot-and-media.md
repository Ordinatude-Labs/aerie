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

## Open items

- This document is a stub. The retention rules above are decided; the `Capture` trait,
  the X11 backend, and the portal backend are not built.
