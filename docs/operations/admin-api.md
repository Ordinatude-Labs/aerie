# The admin read surface

The interface reads the hub through four `GET` routes. They are **read only**: a pause,
a kill switch, or a revocation stays on the command line, because a browser tab is the
easiest thing in this system to leave open.

## The key

```
aerie-hub apikey new --label ui --admin
```

`--admin` is what grants the surface. A key issued for a chat client has no admin role
and is refused with `403`, so a client key cannot enumerate the fleet. Send the key as a
bearer token:

```
curl -H "Authorization: Bearer $AERIE_ADMIN_KEY" https://hub.example.com/admin/status
```

## The routes

| Route | Answer |
| --- | --- |
| `GET /admin/status` | Hub version, protocol, machine counts, open jobs, audit row count and head hash, the fleet hold when one is set, the store's dialect, and the hub lease — the holder, the epoch, when it was last renewed, and how many running jobs it holds — which is how an operator sees which of two hubs is answering and how far a drain has gone |
| `GET /admin/machines` | One row per machine: id, hostname, OS, architecture, status, the hold when the machine is stopped (`held`: reason and since, null when it is ready), and the binary integrity hash recorded on the first heartbeat (`integrity`, empty when none is recorded) |
| `GET /admin/jobs` | The last 100 jobs: id, machine, status, risk class, the network policy it ran under, start and finish, and the failure reason. **The argv is not included**, because it can hold a secret |
| `GET /admin/audit` | The last 100 audit rows with their detail |

Answers are JSON objects with a single named array (`machines`, `jobs`, `events`), so a
client never has to guess a shape from an empty list.

| Status | Meaning |
| --- | --- |
| `200` | Read. |
| `401` | No key, or a key that does not verify. |
| `403` | A key without the admin role. |
| `405` | A method other than `GET`. |
| `500` | The read failed. The reason is in the hub log, not in the answer. |

## What it does not do

- No write of any kind. A button in a browser cannot stop the fleet, and the command
  line cannot be reached by a stolen browser session.
- No pagination: 100 rows is the cap, and a caller that needs more reads the database or
  the audit export.
- No job output. Output can be large and can hold secrets; it goes with `aerie-hub run`
  or the export.
- No project filter yet: the routes answer for the whole hub, because a project scope on
  a read key is a decision about tenancy that this version does not make.
