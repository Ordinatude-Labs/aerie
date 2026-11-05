# 0020: A capture is confirmed at the machine, per act, and `--yes` is a person saying so

Status: accepted (Phase 4), built in §7.49.174.

Parent: [docs/README.md](../README.md).

## Context

A capture — the screen, the microphone, the camera, the clipboard, or the keyboard — is the one
action that reads without the person having to type anything. The record in
`capture-consent.json` says who allowed it and until when, and it is written by a command that a
person runs on that machine. The line a capture prints says it is happening, and the banner
([§7.49.173](../plan/implementation-plan.md#749173-the-banner-that-would-have-disconnected-the-agent))
says so in the interface.

None of that is a question. A consent is a standing permission: it is granted once, for up to
thirty days, and after that a capture is a command that finds a live record and reads. The owner
decided on 2026-11-02 that a running capture needs a visible indicator **and** a consent
confirmation. This record is the second half.

The plan's threat model already holds that a capture which nobody can see is the thing to prevent.
A record that is never asked about again is how a capture becomes invisible: the permission is
weeks old, the terminal line scrolls past a person who is not looking, and the banner is on a page
nobody has open.

## Decision

**A capture asks the person at the machine, per act, before it reads anything.**

- The question goes to `/dev/tty` and not to standard input: a capture whose output is piped still
  has a person at the terminal that ran it, and that person is who the question is for.
- The answer is exactly `yes`, in any case, without its line ending. `y`, a blank line, an end of
  file, and a word that means "not now" are all a refusal, because a confirmation a stray keystroke
  passes is not a confirmation.
- The question waits [`CONFIRM_TIMEOUT`] — thirty seconds — and then refuses. It does not wait for
  a person who has walked away.
- The consent is checked **first**. A machine that has not been told captures nothing, and a
  confirmation cannot replace the record.
- With no controlling terminal — cron, a service, a script — there is nobody to ask, so the capture
  proceeds only when `--yes` was passed, and refuses otherwise with a sentence that says so and
  names the flag.
- Every accepted confirmation is audited as `capture.confirmed` with the kind, the account, the
  consent's expiry, and the **source**: `terminal` or `flag`. The two are not the same act, and the
  difference is what an owner reads later to see that a machine captured with nobody present.

## Consequences

- A script that captures has to say `--yes`, which is a line in the script that a reader can see.
  The check scripts in `scripts/` do, and `capture-check.sh` proves the refusal for the case that
  does not.
- A job that runs `aerie-agent input` cannot answer, so it needs `--yes` in its argv, and the audit
  row then says `flag` for a capture that happened inside a job. That is honest: the person who
  approved the job said so in advance.
- The confirmation is not a control against an attacker who can run as this account: they can pass
  `--yes`. It is a control against a capture that nobody meant to take — a script left in a
  crontab, a stale permission, a command run against the wrong window — and against the case that
  matters most, a person sitting at the machine who would have said no.
- The agent's remote capture frame (`capture.start`) does not go through this path: it is a session
  the hub opens, and the person at the machine is asked by the same terminal question when the
  desktop is started. This record covers the commands.

## Alternatives considered

- **Rely on the record alone.** Rejected: a thirty-day record is a standing permission, and the
  owner decision put a confirmation beside the indicator.
- **Read the answer from standard input.** Rejected: a capture is often run with its output piped
  or captured, and the question would then be answered by whatever the pipe carried.
- **Accept `y`, or a blank line as "yes, the default".** Rejected: an empty answer is what a
  closed terminal and a stray Return both produce.
- **Make `--yes` the default and `--confirm` the opt-in.** Rejected: it would make the safe path
  the one nobody takes.
- **An environment variable instead of a flag.** Rejected: a flag is visible in `ps`, in the
  history, and in the audit row's argv; an environment variable is inherited by every child and
  invisible in a script a week later.

## References

- [Screenshots and media](../security/screenshot-and-media.md)
- Plan [§7.49.160](../plan/implementation-plan.md#749160-the-capture-that-asked-nobody-and-said-nothing),
  [§7.49.173](../plan/implementation-plan.md#749173-the-banner-that-would-have-disconnected-the-agent),
  [§7.49.174](../plan/implementation-plan.md#749174-the-question-the-record-was-not-asking)
- `crates/agent/src/consent.rs`
