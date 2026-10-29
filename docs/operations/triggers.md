# Webhook triggers

A trigger is a URL that starts a command on a machine. It is how something outside
Aerie — CI, a monitoring system, a script on another box — asks for work.

```
aerie-hub trigger add deploy --machine <id> --cwd /srv/app -- /usr/local/bin/deploy
deploy
3ebc2c19a298a0f2b9decdcad07fd0a15924650e59d508184dc10c3af65688f1
```

The second line is the **secret**. It prints once, and nothing stores it: it is
derived from the master key and the trigger identifier, so the hub recomputes it on
every request. A copy of the database without the master key cannot sign a request.
`aerie-hub trigger secret <name>` prints it again for the operator who holds the hub.

## Sending one

```
timestamp=$(date +%s)
signature=$(aerie-hub trigger sign deploy "$timestamp" body.json)
curl -sS -X POST "https://hub.example.com/hooks/deploy" \
  -H "X-Aerie-Timestamp: $timestamp" \
  -H "X-Aerie-Signature: $signature" \
  -H "X-Aerie-Event: $ref" \
  --data-binary @body.json
```

`trigger sign` prints `sha256=<hex>`, the value the header expects. Without the hub
at hand the same value comes from the shell:

```
printf '%s.%s' "$timestamp" "$(cat body.json)" \
  | openssl dgst -sha256 -hmac "$secret" -r | cut -d' ' -f1
```

The signature covers the **exact bytes**: `HMAC-SHA256(secret, "<timestamp>.<body>")`,
where the secret is the hex string and the separator is a literal dot. Send the same
bytes you signed — `--data-binary @file`, not `-d "$body"` with a trailing newline from
a heredoc. A one-byte difference is a refused request, and the answer says only that
the signature does not match.

- `X-Aerie-Timestamp` is Unix seconds. A request more than **300 seconds** from the
  hub's clock is refused.
- `X-Aerie-Signature` is `sha256=` followed by the HMAC-SHA256, in hex, of
  `<timestamp>.<body>` keyed with the secret.
- `X-Aerie-Event` is optional. It is the identity of the delivery: two requests with
  the same identifier inside the window are the same event, and the second is
  refused. Without it the SHA-256 of the body is used, which stops a resend of an
  identical request.

The body is a signal. It is never passed to the command, never reaches a shell, and
never becomes an argument — the command is the one stored on the trigger.

## Machine events

A trigger can watch the fleet instead of a request:

```
aerie-hub trigger add on-arrival --on machine.online --machine <id> --cwd /srv -- \
  /usr/local/bin/notify
aerie-hub trigger add on-departure --on machine.offline --cwd /srv -- /usr/local/bin/rebalance
```

`--on machine.online` fires when an agent session opens; `--on machine.offline` fires
when it closes. Such a trigger has **no URL and no secret** — `trigger add` says so
instead of printing one — and nothing can call it from outside.

The command runs on the trigger's `--machine`, or on the first active machine when none
is named, because the machine the event is *about* is arriving or gone. That is the
coordination case: when the laptop leaves, run the rebalance on the server.

Coalescing is per machine and event: the event identifier is `<machine>:<event>`, and a
second one inside 60 seconds is ignored. A machine that flaps therefore does not become
a storm, and another machine's arrival is still its own event. Audit rows:
`trigger.event` for the event, then `trigger.fired` or `trigger.refused` for what
happened. A trigger cannot approve anything, so a machine event that needs an R2 action
is refused unless an approval is already valid.

## Connector polls

A connector trigger polls a JSON endpoint and starts work when the endpoint says
something changed:

```
aerie-hub trigger add from-api --cwd /srv -- \
  --poll-url https://api.example.com/items --poll-every 60 --poll-cursor next
```

- The hub sends `GET <url>` with `X-Cursor: <last cursor>` once it has one.
- The endpoint answers JSON, and the dotted `--poll-cursor` path names the new cursor:
  `next`, or `data.cursor`. A number and the same number as a string are the same
  cursor.
- A cursor that did not move is **not** an event, so the endpoint can answer the same
  document every poll. A cursor that moved is one event, whatever the body held.
- The stored cursor is where the poller resumes after a restart, so a hub that was down
  does not replay its history. Audit row `trigger.polled` with the cursor.
- A failed poll is recorded as `trigger.poll_failed` and the next one waits the full
  interval, so a broken endpoint is not hammered.

The transport is deliberately narrow: `https` only, plaintext only on loopback (which is
how a test stands a server up), no redirects, no request body, a 20-second timeout and a
1 MiB response cap. A connector cannot be pointed at a host and then bounce to another.

### A list of events in one poll

A body may report more than one event. When the answer holds an `events` array, each entry
is one event and the work runs once per entry:

```
{ "next": "c-9", "events": [ {"id": "a1"}, {"id": "a2"} ] }
```

- `id` is a string or a number and is what dedupe and the audit row use. An entry without a
  usable `id`, or an `events` value that is not an array, is a **refused poll**: the answer
  is recorded as `trigger.poll_failed` with the reason, nothing runs, and the cursor does not
  move, so the same window is asked for again.
- One poll carries at most 50 events. More is refused with the number in the reason, because
  a connector that answers thousands is either broken or flooding the queue.
- A repeated `id` is skipped: this connector made somewhere else in this store remembers
  every identifier it has run for a week, so an endpoint that answers its whole window every
  poll does not run the same work twice. The memory is the replay table, and it is pruned on
  every poll.
- `next` is the cursor as before. The single-cursor shape still works: a body with no
  `events` is one event when its cursor moved, exactly as it was.

### A credential that expires

A credential can be given an expiry and a way to renew itself. Both secrets come from one
pipe, the credential on the first line and the refresh token on the second:

```
printf '%s\n%s\n' "$ACCESS" "$REFRESH" | aerie-hub trigger credential from-api \
  Authorization --stdin --refresh-url https://api.example.com/token \
  --refresh-stdin --expires-in 3600
```

The hub then renews the credential without a person:

- Before a poll, an expired credential is renewed. After a poll, a `401` or `403` renews it
  once and retries once — one refresh and one retry, never a loop.
- The exchange is a JSON `POST` to the refresh URL with
  `{"grant_type":"refresh_token","refresh_token":"..."}`. The answer is expected to hold
  `access_token` and may hold `expires_in` and a rotated `refresh_token`.
- The new credential and any rotated refresh token are sealed with the store's data key.
  Neither the old nor the new value reaches the audit chain: the row is `trigger.refreshed`
  with the expiry and whether the token rotated.
- A refusal from the refresh endpoint records `trigger.poll_failed` and the next poll waits
  its interval. A connector in that state is visibly broken rather than silently asking for
  data it is not entitled to.

A connector that needs a credential gets one from standard input:

```
printf '%s' "Bearer $TOKEN" | aerie-hub trigger credential from-api Authorization --stdin
```

The value is sealed with the store's data key and sent as `Authorization: <value>` with
every poll. It is never printed, never written to the audit chain, and never placed in a
job. The audit row `trigger.credential` records that a credential exists and which header
carries it, and nothing else.

`--stdin` is required: a credential on the command line is in the process list. A
credential that cannot be opened — a hub without the master key, or a bad seal — records
`trigger.poll_failed` and the poll is **not sent**, so a connector never asks for data it
is not entitled to.

A connector has **no URL of its own and no secret** — `trigger add` says so — and the
request routes refuse it, so a caller cannot start work that was meant to follow a poll.

## API ping

A caller that already holds an API key and cannot compute an HMAC can start the same
trigger at `/ping/<name>`:

```
curl -sS -X POST "https://hub.example.com/ping/deploy" \
  -H "Authorization: Bearer $AERIE_KEY" -d '{"ref":"main"}'
```

The key is the credential: there is no timestamp and no signature, so a ping is
weaker than a webhook and the webhook is the one to prefer. Everything else is the
same — the same throttle, the same `--require-key` and `--filter` checks, the same
gate, the same audit rows, and the same body that never reaches the command. It
writes `trigger.pinged` with the key identifier, so a key that pings is visible in the
audit chain. The key's own rate limit applies as well.

## What the body must be

A body is untrusted input, and it never reaches the command. Two checks decide
whether the trigger acts on it:

```
aerie-hub trigger add deploy --require-key ref --filter ref=main \
  --cwd /srv/app -- /usr/local/bin/deploy
```

- `--require-key <key>` (repeatable) refuses a body that is not a JSON object, or one
  that does not hold the key. The answer is `422`.
- `--filter path=value` acts only when the body matches. The path is a dotted key path
  with no expression language (`ref`, `pull_request.draft`), and a JSON string is
  compared without its quotes, so `ref=main` matches `{"ref":"main"}`.

An event the filter does not match is **not an error**: the answer is `202` with
`{"status":"filtered"}`, and an audit row `trigger.filtered` records it. That
distinguishes "your event was understood and not for me" from "you are not allowed",
which is what a caller needs to tell a retry from a bug.

## What a trigger cannot do

A trigger starts work and nothing else. The request goes through the same admin
channel as a job typed at the command line, so:

- A held fleet, a quarantined machine, or a revoked machine refuses it.
- An R2 or R3 command needs a per-action approval that is already valid. **A trigger
  can never approve**, so unattended work has to be R0 or R1.
- The body cannot change the command, the machine, or the directory.

Every attempt writes an audit row: `trigger.fired` with the job, `trigger.refused`
with the reason. A signature failure, a stale timestamp, and a replay are refused
before anything is read from the database except the trigger itself.

## Answers

| Status | Meaning |
| --- | --- |
| `202` | The work was queued. The reply does not wait for it. |
| `401` | Stale timestamp, wrong signature, or a replay. |
| `404` | No such trigger, or it is switched off. |
| `409` | The hub's gate refused the work. The audit row says why. |
| `429` | The trigger is over its rate limit. |
| `401` | A ping with no valid API key. |
| `413` | The body is larger than 64 KiB. |
| `422` | The body does not hold the keys the trigger requires. |
| `503` | The hub is not serving, so nothing can be queued. Retry. |

## Managing them

| Command | Effect |
| --- | --- |
| `trigger add <name> [--machine <id>] [--cwd <dir>] [--container [IMAGE]] -- <argv>` | Add one, and print its secret. |
| `trigger list [--json]` | Show every trigger, its state, and how many times it fired. |
| `trigger secret <name>` | Print the signing secret again. |
| `trigger rotate <name>` | Retire the current secret and print the new one. The URL does not move. |
| `trigger limit <name> <n>` | Allow `n` accepted events a rolling minute. `0` turns the limit off. |
| `trigger enable <name> [--off]` | Switch it on or off. A disabled trigger answers `404`, so a scanner learns nothing. |
| `trigger add ... --on machine.online` | Watch an event instead of a URL. |
| `trigger add ... --poll-url <url> --poll-every <secs> --poll-cursor <path>` | Poll an endpoint for events. |
| `trigger credential <name> <header> --stdin` | Seal a credential the connector sends with every poll. |
| `trigger sign <name> <timestamp> <file>` | Print the signature for a body, so an integration can be checked by hand. `-` reads standard input. |
| `trigger remove <name>` | Delete it and its replay history. |

## Rotation

```
aerie-hub trigger rotate deploy
deploy
d2509339…
```

The secret is derived from the master key and `<identifier>:<version>`, so a rotation
increments the version and the old secret stops working **at once**. The identifier,
and therefore the URL, does not move, so a CI job keeps its configuration. There is
one live secret per trigger — rotation is a revocation and a reissue in one step, and
nothing accepts the old secret "for a while". Audit row: `trigger.rotated`.

## Rate limit

Every trigger allows **60 accepted events a rolling minute** by default.
`trigger limit <name> <n>` changes it and `0` turns it off. Over the limit the answer
is `429`, recorded as `trigger.refused` with the reason.

The count is durable, in the replay table, so it holds across a restart and across
processes rather than living in one process's memory. It is checked **after** the
signature: a stranger who cannot sign cannot spend the trigger's budget or lock the
real caller out.

## The listener

Hooks are served by `aerie-hub api`. That command no longer needs a model provider: a
hub that serves only the interface, the health check, and the hooks starts without
`AERIE_BASE_URL`, and a request to `/v1/chat/completions` answers that no provider is
configured.

## What is not built

- Event sources beyond online and offline: job failure, a file change in a root, a
  metric threshold.
- A refresh that is not the OAuth 2.0 refresh grant: a provider with a different exchange
  needs its own code.

- A rate limit that is not a rolling minute: there is no per-hour or burst-shaped
  limit, and no separate budget for refused requests.
- API-ping, machine-event, and connector triggers.
