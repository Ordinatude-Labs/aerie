# 0017: Notification transports and what they may carry

Status: accepted (Phase 4).

Parent: [docs/README.md](../README.md).

## Context

The plan lists notification channels and rules — in-app, desktop, push, email, Slack, Teams,
and webhook — with quiet hours and digests. Every channel except in-app is egress to a third
party, and the hub has no egress by design: the only destination it reaches today is the
provider it is configured with. A channel is therefore a network decision before it is a
feature.

## Decision

1.0 carries all the channels: in-app, desktop, push, email, Slack, Teams, and webhook.

- **Slack and Teams are presets, not code paths.** Both are webhook deliveries with a
  message shape; they share the webhook transport.
- **Email** uses the SMTP configuration the mail feature already has.
- **Desktop** is a local notification and opens no socket.
- **Push** is carried as a channel and a device-token store. There is no transport until a
  mobile client registers a device, which is Phase 11. A push rule with no registered device
  is recorded as undeliverable, not silently dropped.

Every network destination obeys one rule, as the owner chose:

- A rule names an explicit URL, and that URL's host must be on the rule's allowlist. A rule
  cannot name an arbitrary host, and a redirect is not followed.
- The payload is fixed: the event name, the machine, the job or approval identifier, the time,
  and one line of the configured reason. It never carries an argument vector, job output, a
  prompt, a reply, or a secret.
- Quiet hours suppress delivery and record the hold. A digest collapses held rows into one
  message per rule per period and sets `last_sent_at`, so a retry cannot resend the same day.
- Delivery failures back off, are recorded with the error class, and never retry unbounded.
- A 4xx refusal other than 429 disables the rule after the recorded threshold; a 5xx is
  retried.

## Consequences

- A notifier module and a `notification_rules` table already exist for the cursor, quiet
  hours, and pending rows; the transport is the missing half.
- The egress allowlist for notifications is separate from the agent's network allowlist and
  the provider egress list. Three lists, three decisions, and the operator sees each one.
- Push without a device is a recorded state, so the channel can ship before Phase 11 without
  pretending to deliver.
- A rule that names a host outside its allowlist is refused at save time, not at delivery
  time.

## Alternatives considered

- **In-app only for 1.0.** Rejected by the owner: an alert that cannot leave the machine is
  not an alert when the machine is the thing that failed.
- **Any URL the owner types.** Rejected: a rule becomes an arbitrary egress path, and a typo
  becomes a data leak.
- **Include a short summary in the payload.** Rejected: a summary is derived from output, and
  output can hold a secret.

## References

- [Plan 7.36 Notifications, escalation, and human handoff](../plan/implementation-plan.md#736-notifications-escalation-and-human-handoff)
- [Operations: notifications](../operations/notifications.md)
