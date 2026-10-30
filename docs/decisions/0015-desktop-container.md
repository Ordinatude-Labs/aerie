# The desktop container

Status: proposed, first step built.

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

The **surface is not decided here**. Streaming a display to a browser raises questions this
record does not answer: whether the stream is pixels or a protocol, whether it is terminated at
the hub or at the agent, and what the audit row for a watched session contains. Stage one is the
plan: what would start, or why nothing can.

## What is built

`aerie-agent desktop [--json]` reports the runtime, the image, and the display a session would
use, and refuses with a reason when the image is unset, not on the allowlist, or the machine has
no runtime. It starts nothing. `container::desktop_plan` is the whole of it, with tests for the
three refusals and for two sessions not sharing a display.

## Consequences

- A desktop cannot be started by accident: the configuration has to name an image, and the
  command that reports the plan starts nothing either.
- The audit story is still owed. A watched desktop is the first surface where the *observer*
  matters as much as the command, and the plan does not record one.
- The job container's guarantees (no network, bounded memory, a kill that removes the container)
  have to be re-decided for a session that is expected to live: `--network none` cannot hold for
  a desktop that is meant to be used, so this is a place where the two container shapes diverge.
