# Notifications

Status: delivery, the rules over audit actions, quiet hours, the digest at a chosen hour, the
channel table, and the retry with backoff are built. Two channels are refused by name and this
page says why rather than implying otherwise.

**Held rows have a cap of 500 per rule.** A rule that is inside its quiet hours, or waiting for
its digest hour, holds each event in `notification_pending` until it sends. At the cap the oldest
held row is dropped to make room for the newest, so an audit storm cannot grow the table past the
bound. The digest names the recent events it kept and says when the cap was reached, so a reader
knows the count is a floor rather than the whole storm.

The channel scope and the egress rule are decided in
[ADR 0017](../decisions/0017-notification-transports.md): a network destination is a per-rule URL on
the rule's allowlist, and the payload is fixed and never carries an argv, output, prompt, reply, or
secret. ADR 0017 also carried `desktop` and `push`; neither is built, and each is refused by name.
`desktop` needs the desktop app, which is out of scope by
[ADR 0024](../decisions/0024-desktop-app-out-of-scope.md), and `push` needs a device, which no client
registers, because the mobile track is dropped for this version by
[ADR 0029](../decisions/0029-mobile-track-dropped.md).

A notification leaves the machine, so it is a fixed shape and a signed request. One command
sends it, and the receiver can verify it with the same recipe a trigger uses.

Parent: [docs/README.md](../README.md).
Decision: [docs/security/threat-model.md, Decisions](../security/threat-model.md#decisions).

## Send one

```bash
# The local transport: one line on standard error, one audit row.
aerie-hub --data-dir /var/lib/aerie notify send job.failed \
  --severity critical --summary "the nightly build failed"

# A signed webhook. The secret comes from standard input and never reaches an
# argument list or a shell history.
printf '%s\n' "$SECRET" | aerie-hub --data-dir /var/lib/aerie notify send job.failed \
  --severity critical --summary "the nightly build failed" \
  --link "https://ci.example.test/builds/42" \
  --url "https://hooks.example.test/aerie" --secret-stdin
```

The command prints the status code it received and writes one `notification` audit row. It
exits non-zero when the endpoint answers anything but `200` or `204`, so a caller can tell a
delivery from a failure.

## A routine result

A routine can name one channel with `--deliver <channel>`. When a run ends `done`, the hub writes the
workspace record and the inbox message first, then sends one `routine.result` notification through
that channel. The channel is one of the existing kinds: `local`, `desktop`, `webhook`, `slack`,
`teams`, or `email`. No new kind is added.

The notification keeps the fixed shape this page describes: one line of summary, no argv, no output
body, no prompt, and no secret. The run's result is redacted with the same `Redactor` the inbox uses
and cut to the summary limit. The full result stays in the workspace and the run record.

A routine that names a channel which does not exist, or one that is disabled, is refused when the
routine is added. A failed run keeps its own alert and posts no result. An empty destination keeps
the inbox as the only place.

## Rules

A rule watches audit actions, so a notification arrives without anything calling the command.
The reader runs in the serving process and looks at the audit log once a second.

```bash
# A failed job, written down.
aerie-hub --data-dir /var/lib/aerie notify rule add failed-jobs \
  --action job.finished --filter status=failed --severity warning --cooldown 60

# Everything a rule about schedules sees, to a webhook.
printf '%s\n' "$SECRET" | aerie-hub --data-dir /var/lib/aerie notify rule add paused \
  --action 'schedule.*' --severity warning \
  --target https://hooks.example.test/aerie --secret-stdin

# Held between 22:00 and 07:00 London time, and sent as one digest after that.
aerie-hub --data-dir /var/lib/aerie notify rule add overnight \
  --action 'job.*' --severity warning --quiet 22:00-07:00 --timezone Europe/London

aerie-hub --data-dir /var/lib/aerie notify rule list
aerie-hub --data-dir /var/lib/aerie notify rule disable failed-jobs
aerie-hub --data-dir /var/lib/aerie notify rule remove failed-jobs
```

| Field | Rule |
|---|---|
| `--action` | One action exactly, or a prefix that ends with `.*`. `job.*` matches `job.finished` and not `jobs.finished` |
| `--filter` | `path=value` over the audit detail, the same form a trigger uses, for example `status=failed` |
| `--severity` | The severity the notification carries |
| `--target` | `local`, or an `http(s)` URL with `--secret-stdin` |
| `--cooldown` | Seconds between two sends of the same rule. Default 60, so a hundred failures is one notification |
| `--quiet` | `HH:MM-HH:MM`, held instead of sent. Wraps midnight, so `22:00-07:00` is quiet at 23:00 and 06:00 |
| `--timezone` | The IANA zone the window is in. Default `UTC` |

The reader keeps a cursor in `notification_cursor` and never moves it back, so a restart
resumes where it stopped. A rule added later starts at the present rather than replaying the
log. An action whose name starts with `notification` is skipped, so a rule cannot feed itself.

The summary is built from the action, the audit row's `status`, and the machine, and never from
the detail: a job's detail holds its argument vector and its working directory, and a
notification leaves the machine.

## Quiet hours and the digest

A rule with `--quiet` does not drop what it matches. It holds the notification in
`notification_pending` and the reader sends one digest when the window closes:

```
3 held during quiet hours: job.finished, schedule.paused
```

The digest carries the highest severity it held, so a mixed batch that holds one `critical`
arrives as `critical`. Its summary names the count and up to three events and then says how
many others there were. It is one notification, so the cooldown applies to it like any other.

A rule holds at most 500 rows. At the cap the newest event is kept and the oldest is dropped, so
the digest describes the recent end of the storm. When that has happened the digest says so:

```
500 held during quiet hours: job.finished, schedule.paused; the held list was at its cap, so older events were dropped
```

`aerie-hub notify rule flush <name>` sends what a rule is holding now and clears it. The
reader calls the same function when the window closes, so the command line and the serving
process cannot disagree about what a digest says. A second flush answers `nothing held`.

The window is minutes of the day in the rule's zone, not a timer, so a rule written in
`Europe/London` keeps 22:00 local across a daylight-saving change, and a hub that was down
during the window sends the digest when it comes back rather than losing it.

## A delivery that fails

A rule keeps two counters: how many deliveries failed in a row, and the earliest time the
next attempt may run. The wait after each failure is 30 seconds, 2 minutes, 10 minutes, 30
minutes, and then an hour, which is the floor. A delivery that succeeds clears both.

The rule's `cooldown` and its backoff both apply, so a receiver that is down is asked once
per backoff and not once per tick, and a receiver that comes back is reached within the hour.
The audit row for a failed attempt is the log line naming the rule and the delay; the fact
that the rule has not sent is what `notify rule list` shows in `last_sent`.

## The payload

Five fields, always the same five, in one order:

```json
{"event":"job.failed","severity":"critical","summary":"the nightly build failed","ts":1700000000,"link":"https://ci.example.test/builds/42"}
```

| Field | Rule |
|---|---|
| `event` | Lower-case letters, digits, dots, dashes, and underscores. No spaces, no leading or trailing dot. |
| `severity` | `info`, `warning`, or `critical`. The set is closed. |
| `summary` | One line, 200 characters at most, no control characters |
| `ts` | Unix seconds |
| `link` | `http://` or `https://`, 512 characters at most, or absent |

There is no field for a command line, a file path, or output. That is the control: a
notification travels to a third-party URL, and a payload that can hold anything becomes a
leak at the first endpoint that logs it. A summary that holds a newline is refused with
`the summary must be one line without control characters`, because a newline lets one field
become two lines in whatever reads it.

## Verify one

The signature is `HMAC-SHA256(secret, "<timestamp>.<body>")` in lower-case hex, in the
header `X-Aerie-Signature`, with the timestamp in `X-Aerie-Timestamp`. That is the same
scheme as a trigger, so a receiver has one check for both.

```bash
body=$(cat payload.json)
ts=1700000000
printf '%s.%s' "$ts" "$body" | openssl dgst -sha256 -hmac "$SECRET" -hex
```

[scripts/notify-receiver.py](../../scripts/notify-receiver.py) is a working receiver: it
verifies the signature in constant time, writes the body, and answers `200`. Point a
notification at it while testing:

```bash
python3 scripts/notify-receiver.py 9000 body.json verdict ok secret &
printf 'secret\n' | aerie-hub --data-dir ./data notify smoke.ok \
  --summary "a test" --url http://127.0.0.1:9000/hook --secret-stdin
cat verdict   # prints "ok"
```

A receiver compares the signature before it reads the body, in constant time, and rejects a
timestamp older than its own tolerance. A notification that is replayed is otherwise a
delivery, and the sender does not retry, so the receiver cannot tell a retry from an attack
by the body alone.

## What is not built

- **The desktop channel.** `desktop` is refused by name. The desktop app it would arrive with is
  out of scope for this version by [ADR 0024](../decisions/0024-desktop-app-out-of-scope.md), so
  this is a decision and not a gap.
- **Push.** `push` is refused by name: it needs a device, and no client registers one, because the
  mobile track is dropped for this version by
  [ADR 0029](../decisions/0029-mobile-track-dropped.md). This is a decision and not a gap.


## Why these choices

| Choice | Reason |
|---|---|
| Fixed payload | A notification is the one thing that leaves the machine by design. A free-form field would make every receiver a place where a command line could end up |
| The trigger signature | One scheme to document, one recipe to verify, and one secret an operator already knows how to rotate |
| Secret on standard input | An argument list is visible in `ps` and a shell history; standard input is not |
| A local transport | The first notification has to go somewhere before a receiver exists, and "written down" is a place |
| No retries | A retry is a decision about duplicates, and a receiver that cannot tell a retry from a replay is worse than a delivery that failed once and said so |
