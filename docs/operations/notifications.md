# Notifications

Status: delivery is built. Rules that turn an audit action into a notification are not
built, and this page says so rather than implying otherwise.

A notification leaves the machine, so it is a fixed shape and a signed request. One command
sends it, and the receiver can verify it with the same recipe a trigger uses.

Parent: [docs/README.md](../README.md).
Decision: [docs/security/threat-model.md, Decisions](../security/threat-model.md#decisions).

## Send one

```bash
# The local transport: one line on standard error, one audit row.
aerie-hub --data-dir /var/lib/aerie notify job.failed \
  --severity critical --summary "the nightly build failed"

# A signed webhook. The secret comes from standard input and never reaches an
# argument list or a shell history.
printf '%s\n' "$SECRET" | aerie-hub --data-dir /var/lib/aerie notify job.failed \
  --severity critical --summary "the nightly build failed" \
  --link "https://ci.example.test/builds/42" \
  --url "https://hooks.example.test/aerie" --secret-stdin
```

The command prints the status code it received and writes one `notification` audit row. It
exits non-zero when the endpoint answers anything but `200` or `204`, so a caller can tell a
delivery from a failure.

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

- **Rules from audit actions.** The decision is that a notification is a rule over audit
  actions, with quiet hours and a digest. This build has the delivery and no rules: something
  has to call `aerie-hub notify`.
- **Retries.** A delivery is one attempt. A failed attempt is an exit code and an audit row.
- **Digests and quiet hours.** Both are properties of a rule engine.
- **A channel table.** The URL and the secret are arguments, not rows, so there is no place
  for a second receiver. That is deliberate until the rules exist.

## Why these choices

| Choice | Reason |
|---|---|
| Fixed payload | A notification is the one thing that leaves the machine by design. A free-form field would make every receiver a place where a command line could end up |
| The trigger signature | One scheme to document, one recipe to verify, and one secret an operator already knows how to rotate |
| Secret on standard input | An argument list is visible in `ps` and a shell history; standard input is not |
| A local transport | The first notification has to go somewhere before a receiver exists, and "written down" is a place |
| No retries | A retry is a decision about duplicates, and a receiver that cannot tell a retry from a replay is worse than a delivery that failed once and said so |
