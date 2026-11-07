# 0034: A desktop notification is a row the window reads

Status: accepted. Supersedes the part of [ADR 0017](0017-notification-transports.md) that refused
the `desktop` kind.

Parent: [docs/README.md](../README.md).

## Context

The notification transports are a closed set: `local`, `webhook`, `slack`, `teams`, and `email`.
What a rule tells somebody is a row, and a channel is where it goes ([ADR 0017](0017-notification-transports.md)).
Two kinds were refused by name — `push`, because the mobile track is dropped ([ADR 0029](0029-mobile-track-dropped.md)),
and `desktop`, because the desktop application was out of scope ([ADR 0024](0024-desktop-app-out-of-scope.md)).

The `desktop` refusal has expired. [ADR 0030](0030-native-desktop-app.md) put the application in
scope, it is built, and it has a notification call that raises a desktop notification through the
session bus (§7.49.220). What it did not have was a way for a *rule* to reach it: the four things the
window announced were the state changes its own watcher compares — a handover, a hold, a provider
that needs a restart, and a request waiting for a person.

There is also no transport between a hub and a window. The window starts its own hub on loopback and
reads it over HTTP (ADR 0032); a hub on a server has no window at all. So "deliver to the desktop"
cannot be a push, and pretending otherwise would be a channel that works only when the two happen to
be one process.

## Decision

**The `desktop` channel is a row, and the window's read is the delivery.**

- `notification_channels.kind` gains `desktop`, and its target is `local`, exactly like the `local`
  kind. Migration `0093` widens the CHECK constraint; the PostgreSQL form replaces the constraint in
  place and the SQLite form rebuilds the table.
- A delivery writes one row to `desktop_notifications` with the fixed payload every transport
  carries — `event`, `severity`, `summary`, `ts`, `link` — plus the rule that fired it. The table has
  no column for an argv, an output, a prompt, a reply, or a secret, so a payload that carries one
  cannot be stored. That is the same rule ADR 0017 applies to every other transport.
- `GET /admin/notifications` and the window's `/window/notifications` answer the rows, newest last.
  The window polls on the same timer as its other surfaces, announces each identifier once, and
  remembers the ones it has announced. The prefix stays read-only and loopback-only, so this adds no
  write and no remote reader.
- A row waits a day and is then pruned by age. A window that was closed for a week opens onto a
  queue and not onto an archive, and nothing depends on a reader having seen a row: there is no
  read-marking, because a mark would be a write.
- `push` stays refused by name. It needs a device, and no client registers one.

## Consequences

- A rule can now reach the window, which is what "in-app" in ADR 0017 promised and what the desktop
  application made possible.
- A hub with no window — a server — accepts the channel, stores the rows, and announces nothing. That
  is the same answer the `local` transport gives a machine with no terminal attached, and the row is
  evidence that the rule fired.
- A window that starts after a notification was delivered still shows it, within the day. A window
  restarted within the day will announce an unread row again, because the "announced" set lives in
  the process. That is the right direction for a notification and the wrong one for a queue; the
  queue is the Security surface, and this is not it.
- The audit row for a delivery names `desktop`, so the chain says which transport was used even
  though the transport is a table.
- The batch of rows is bounded by the read's limit, and the prune is one delete per read. A rule that
  fires thousands of times a day fills the table between prunes; the limit makes the window's answer
  bounded and the prune keeps the table from growing without one.

## Alternatives considered

- **A socket from the hub to the window.** Rejected: the window is a client of its hub, and a hub on
  a server has no window to open a socket to. It would also be a second transport with its own
  authentication for one kind.
- **Reuse the `local` kind and let the window read the audit chain.** Rejected: the audit chain is
  the record, not a queue. Reading it would put every audited action on every window, and the
  `desktop` kind exists so a rule chooses what the window sees.
- **Deliver only when the hub and window are one process.** Rejected: the delivery would be a
  special case that no test of the channel could reach, and a hub restarted by the window would
  deliver nothing that arrived while it was down. The table works in both cases.
- **Mark rows read when the window shows them.** Rejected for now: a mark is a write, and the
  window's route is read-only by decision (ADR 0032). The in-memory set is enough for one process,
  and a restart re-announcing one unread row is better than a write path into the window's prefix.

## References

- [ADR 0017](0017-notification-transports.md), [ADR 0029](0029-mobile-track-dropped.md),
  [ADR 0030](0030-native-desktop-app.md), [ADR 0032](0032-a-loopback-peer-is-the-owner-on-the-chat-route.md)
- Plan [§7.49.225](../plan/implementation-plan.md#749225-the-channel-that-was-refused-for-a-reason-that-expired)
- `crates/store/src/desktop_notifications.rs`, `crates/hub/src/notify_rules.rs`,
  `crates/desktop/src/watch.rs`
