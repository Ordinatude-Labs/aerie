# Hub

Status: partial. Storage, the key hierarchy, the audit chain, and the machine enrolment commands work. The network server, the orchestrator, and the OpenAI-compatible API are open.

The hub is the control plane. It serves the UI, terminates agent connections, runs the orchestrator, and exposes the OpenAI-compatible API. It binds to loopback by default.

Parent: [docs/README.md](../README.md).

## Design source

- [7.3 Hub crate](../plan/implementation-plan.md#73-hub-crate)
- [7.8 OpenAI-compatible server](../plan/implementation-plan.md#78-openai-compatible-server)
- [7.48 Audit response](../plan/implementation-plan.md#748-audit-response-2026-10-25)
- [7.49 Findings from the Phase 1 build](../plan/implementation-plan.md#749-findings-from-the-phase-1-build)

## Command line

The data directory defaults to `./data` and can be set with `--data-dir` or
`AERIE_DATA_DIR`.

| Command | Effect |
| --- | --- |
| `store init --password-stdin` | Creates the owner, the workspace, the master key, and the recovery key. |
| `store status` | Shows the owner, the workspace, and the schema version. |
| `audit verify` | Checks the audit hash chain. A break is an error. |
| `key status` | Shows the unlock method and the key state. |
| `key recover --replace` | Restores the master key from the recovery key, read from standard input. |
| `notify send <event> --severity <s> --summary <text> [--link URL] [--url URL --secret-stdin]` | Sends one notification: a signed webhook when a URL is given, otherwise one line and one audit row. |
| `notify rule add\|list\|enable\|disable\|remove\|flush` | Manages the rules that turn an audit action into a notification, and sends what a quiet-hours window is holding. See [notifications.md](../operations/notifications.md). |
| `deny --machine <id> [--reason <text>] -- <argv>` | Records a refusal. Three of them for one command in an hour stop the hub asking about it. |
| `approval-key list` | Lists the approval signing keys with their state and public half. |
| `approval-key retire <id>` | Stops a key from signing a new grant and prints the identifier of its replacement. Agents pin the new key on their next welcome. |
| `user add <name> --password-stdin [--role member]` | Creates an account. The password is read from standard input, never from an argument. |
| `user list [--json]` | Lists the accounts and their roles. |
| `user role <name> <role>` | Changes what an account may do: `owner`, `admin`, or `member`. A change that would leave no enabled owner is refused. |
| `user disable <name> [--enable]` | Stops an account signing in, or lets it again. The last enabled owner cannot be disabled. |
| `machine token --lifetime <secs>` | Issues a one-time enrolment token. |
| `machine list` | Lists the enrolled machines. |
| `machine revoke <id>` | Revokes a machine and removes its secret. |
| `machine rotate <id>` | Rotates a machine secret and prints the new one. |
| `machine prune --older-than <secs>` | Revokes machines that enrolled and never connected. |
| `serve --bind <addr> [--allow-remote] [--lease-wait <secs>] [--api-bind <addr> [--allow-origin <origin> …]]` | Serves agent connections. The default is loopback. The hub takes the lease before it opens the port; `--lease-wait` makes it a standby that waits that long for the serving hub to stop, and the default of zero refuses at once. `--api-bind` also starts the API listener in this process, and `--allow-origin` names an origin that may call it from a browser. A desktop stream needs this listener, because the agent sessions live in this process. |
| `run --machine <id> [--container [IMAGE]] -- <argv>` | Queues a job, waits, prints the output, and exits with the status. `--container` asks for a container; the agent decides whether its allowlist permits the image. |
| `schedule add\|list\|pause\|resume\|run\|remove` | Interval schedules. See [schedules.md](../operations/schedules.md). |
| `cancel <job>` | Ends a queued job, or asks a running one to stop. |

A hub can be pointed at a PostgreSQL server with `--database-url` or
`AERIE_DATABASE_URL` instead of the SQLite file in the data directory. The URL is a
secret: it holds the password, so it is read from the environment or the command
line and never reaches the audit chain.

Every command runs as an account. `--as <name>` names it; without the flag it is
the oldest enabled owner, which is what a single-account installation has. The
account is resolved before the command acts, so a name that does not exist, or an
account that is disabled, fails before anything is written. It appears in the
record: `criteria sign` stores that account's identifier as the signer, and the
audit row names it as the actor.

Standard output holds data only: a token, a secret, or a challenge. The log
goes to standard error, so a caller can pipe the data into another command.

## Machine enrolment

An enrolment token and a machine secret are both 32 random bytes. Both are
stored as a single SHA-256 hash. Argon2id is for a password, where an attacker
can guess; there is nothing to guess in 256 bits, and a memory-hard hash on
every agent connect would only cost the hub.

The plaintext prints once. A new plaintext can only come from a rotation.

A token is spent inside the same transaction that writes the machine row, so a
failed insert does not consume the token. The spend is a conditional update, so
two agents that race with one token cannot both succeed.

A machine starts `pending` and becomes `active` when it connects with its secret.
A client that fails before it reads the receipt therefore leaves a `pending` row
that a retry reclaims: the retry presents the same attempt identifier, the hub
rotates the secret, and the same row is reused. The window is five minutes. What
is left after that is revoked by `machine prune`.

A revoked machine, a quarantined machine, and a wrong secret all return the same
answer, so a caller cannot learn which case applies.

Every machine change writes an audit row.

## The admin channel

`run` and `cancel` do not open the database. They send one JSON request to
`admin.sock` in the data directory, mode `0600`, and read one JSON response. The
store belongs to the listener, and a command line asks it rather than reaching
into it.

The channel carries three requests: `run`, `cancel`, and `job_status`. A refusal
carries a code and a message, so the caller rebuilds the same error.

`store status` reports whether the channel is listening.

The socket mode is the whole authentication. A user who can open it can queue a
job on this hub, so `0600` is not a detail: the doctor fails when the mode is
wider and warns when no listener owns the socket.

This is a local channel. A command line on another host needs the authenticated
API, which is Phase 5.

## The doctor

`aerie-hub doctor [--json]` opens the store read-only and reports every check
with a fix. It changes nothing. It runs 10 checks: the schema version, the owner
account, the master key, the recovery key, the audit hash chain, the policy
bundle, the admin channel, the backup record, the fleet hold, the enrolled
machines, and Tailscale. A missing
database is refused, not created, so a mistyped path cannot make an empty
store. See [docs/operations/doctor.md](../operations/doctor.md).

## What reaches the audit log

Jobs and their exits, file reads and writes, machine changes, approvals, fleet
holds and releases, backups and restores, chat turns, planner steps, API requests
and refusals, and provider calls. Each row holds an identifier, a length, a path,
or a duration. None holds a token, a key, a prompt, or a reply, and a test
searches the stored JSON of an API turn for the token and the prompt to prove it.

Two limits are in the code as comments rather than left for a reader to discover:
an `api.request` row is written after the answer, so a crash mid-turn loses it,
and a provider call from the command line writes no row, because only the
listener installs the audit pool.

## Verified installs

`aerie-hub artefact verify --path <file> --signature <file> --public-key <file>`
recomputes the hash, verifies the signature over the file bytes, and records the
result.

A job the policy classifies as an installer is refused unless every argument
that names an existing file has a record whose hash still matches, so the answer
names the path and says whether the record is missing or the file changed. The
agent checks again before it executes, so a change between the two checks does
not slip through. The list of installer programs lives in one place,
`artefacts::is_installer`, and both sides read it.

## Tasks

`aerie-hub task add <title> [--parent <id>] [--machine <id>] [--cwd <path>] -- <command…>`
records a task in a graph, `task list` and `task show` read it, and `task cancel`
cancels a task and every descendant that has not reached a terminal state, in one
statement. The command and the working directory go into the payload that
`task dispatch` reads; without a command the dispatch is refused, and the working
directory must be absolute because the agent refuses a relative one.

A machine that is not active serves nothing: a job, a file read, a file write, and
a terminal are all refused with the state in the message. Fleet operations are the
exception, because an operator has to be able to see and release a machine whatever
state it is in.

A task is claimed once. The claim is a single update whose affected rows are the
answer, so two machines cannot both win, and a machine that is not active is
refused with its state in the message. `dispatch` and `collect` in
`crates/hub/src/tasks.rs` hand a task to a machine as a job: the job goes through
the same admin path as any other, so policy, approvals, the artefact gate, and the
fleet hold apply unchanged and a worker gains nothing it did not have.

`task dispatch <id>` claims the task for a machine and queues the job; it prints
the job id and the new state, and a task that is not pending prints its state and
exits 1 rather than doing nothing. `task collect <id>` reports the state, the exit
code, the tail of standard output, and the tail of standard error under a
`stderr:` line when there is any; while the task is unfinished the state is the
job's, so `queued` (no machine has it yet) and `running` are different answers.
Both go through the admin socket, and a refusal
names the task and the reason.

Work flows forward only when the step before it succeeded. `task release
<parent>` releases the pending children of a parent that is `done`, refuses a parent that is
not finished with its state in the message, and releases nothing when the parent
failed, leaving the children pending for a person to look at. A test with two
enrolled machines proves the parent runs on one, the child on the other, and
neither sees the other's job.

## Approvals

An R2 job needs a grant for its exact argument vector. `aerie-hub approve
--machine <id> -- <argv>...` issues one with a 300 second default life and prints
its id, `run --approval <id>` spends it, and `approvals` lists the state of each.
The grant and the job row are written in one transaction, so a second attempt is
refused. Without a grant the hub refuses before it queues and writes no row.

Each grant is signed with Ed25519 over its body — approval id, machine, action
hash, approver, nonce, and expiry — under a key whose private half is sealed with
the master key in `hub_keys`. The public half goes to every agent in its welcome
and is what the agent pins. The store verifies a stored signature before it sends
a grant, so a row that somebody edits by hand is refused with `the approval is
not signed by this hub`, and an agent holds no key that could sign one.

### Persistence approvals

A change to a protected file is approved by hash, not by path, because a path can
hold different content by the time the agent looks
([ADR 0018](../decisions/0018-persistence-approval-by-hash.md)). The agent reports
each changed path with its baseline and live hash when it connects and once a
minute after; `aerie-hub persist list --machine <id>` shows the report and
`persist grants --machine <id>` the approvals issued for it.
`persist approve --machine <id> --path <path>` issues the same signed grant an R2
job needs, bound to `(path, live hash)`, and refuses a report older than five
minutes unless `--hash` names the content itself. The next report is answered with
the unspent grants, and the agent makes the approved content the baseline when it
verifies one.

The hub records the approval in two tables of its own — the last report per
machine, and which approval rows are persistence ones with the path and hash they
cover — because a signed grant carries an opaque action hash. What it does not have
is the content: the report carries hashes, so an approver decides about a hash.

## The fleet hold

`aerie-hub fleet stop --reason <text>` is the emergency stop. It writes a row,
asks every running job to cancel, and stops the dispatcher from sending a new
start until `aerie-hub fleet release`. The row survives a restart of the
listener, and the command line refuses to queue a job while the fleet is held, so
a caller learns at once instead of watching a job sit in the queue.

`fleet status` prints the hold, its reason, when it was set, and how many jobs are
running. The doctor reports a hold as a warning, because a hold is a decision and
not a fault.

## Backup

`aerie-hub backup --to <file>` writes a consistent copy with `VACUUM INTO`,
refuses to overwrite an existing file, sets mode `0600`, and verifies the copy by
opening it: the migrations must match and the audit chain must verify. The last
successful backup is a row in `settings`, and the doctor warns when there is none
or when it is more than seven days old, and fails when the recorded file is
missing. See
[docs/operations/backup-and-restore.md](../operations/backup-and-restore.md).

## The API

`aerie-hub apikey new --label <text> [--user <name>]` prints a token once and
stores only its SHA-256. The key spends for one account: `--user` names it, and
without it the key belongs to the owner. `apikey list` shows that account in its
last column, and a key whose account was removed shows `-`. `aerie-hub api` serves `POST /v1/chat/completions` for an
OpenAI-compatible client, with `Authorization: ****** and `GET /healthz`
without a key. The model name in the request is ignored and the configured
provider model is used. The listener is loopback by default and needs the mutual
TLS configuration to bind anywhere else. It has no window secret, so loopback
grants no owner authority there: every `/v1` request needs its API key and the
window-only routes are refused (ADR 0069). It serves the read surface and the chat
endpoint from any process, because those read the store. A desktop stream is
different: it needs `serve --api-bind`, because it writes to the live agent
session, and the session belongs to the process that runs `serve`. A request that carries `tools` may be answered with one `aerie_run` tool call and
`finish_reason: tool_calls`. The proposal goes through the planner gate first, so
a call the hub would refuse comes back as one sentence of content instead. The
endpoint never executes the call: execution stays on `aerie-hub plan --execute`,
where a person confirms it. A tool call from an API client is a proposal, not an
action.

`stream: true` answers server-sent events: one chunk per 200 character piece,
split on character boundaries so a multi-byte character is never cut, then
`[DONE]`. The reply is complete before it is split, and the code says so: this is
a truthful event stream over a whole answer, not a token stream pretending to be
one. Tool calls are not implemented.

`GET /v1/models` and `GET /v1/models/aerie` answer behind the same bearer check,
because several OpenAI clients ask for the model list before their first request.
An unknown model is a `404` in the OpenAI error shape. Embeddings are not built.

`--ui-dir` serves the built UI from the same listener: static files with a
`Content-Type` from the extension, an SPA fallback to `index.html` for the
router, and a refusal for any path that canonicalises outside the directory.
`--allow-origin` lists the origins that may call the API from a browser. There
is no wildcard, because a wildcard would let any page on the machine spend the
operator's key.

### The routes the window uses

The native window is a client of this API on loopback, not a privileged back door (ADR 0030). Its
own routes need loopback plus the per-launch `x-aerie-owner-secret` header (ADR 0069); `aerie-hub
api` and `serve --api-bind` have no window secret, so loopback grants them no owner authority.

| Route | Method | Who may call it | What it does |
|---|---|---|---|
| `/setup` | `GET`, `POST` | Any peer; `POST` needs the token the hub printed at startup | The first run: whether the wizard is open, and completing it (ADR 0022) |
| `/rename` | `POST` | The window secret (ADR 0069) | Names the installation |
| `/window/{surface}` | `GET` | The window secret (ADR 0069) | `status`, `secrets`, `teams`, `approvals`, `persist`, `notifications`, `team-audit` (the team's export; `?team=`) — reads, and only reads |
| `/window/conversations` | `GET`, `POST` | The window secret (ADR 0069) | The owner's stored conversations: a bounded list for one `bot`, or a new conversation |
| `/window/conversations/{id}` | `GET`, `POST` | The window secret (ADR 0069) | One conversation's messages, or a title update |
| `/window/conversations/{id}/messages` | `POST` | The window secret (ADR 0069) | Append one `user` or `assistant` turn, or replace the newest answer with `"replace": true`; a failed turn is not stored |
| `/federation/provider` | `POST` | A paired peer, with a grant token | One forwarded model call under a peer grant (ADR 0050); no tools, no streaming, and the provider's credential never leaves this hub |
| `/providers` | `GET`, `POST` | The window secret (ADR 0069) | The installation's model providers: what is stored, and one save that seals a key, moves an endpoint, fixes a model list, or turns a provider off (ADR 0037) |
| `/providers/grants` | `GET`, `POST` | The window secret (ADR 0069) | The owner's provider grants with their caps, expiry, and usage, and one change: `grant` (provider, team or member, models, purposes, caps, days) or `revoke` |
| `/connectors` | `GET`, `POST` | The window secret (ADR 0069) | The connectors and the deny list, and one add, assign, or deny |
| `/handoffs` | `GET`, `POST` | The window secret (ADR 0069) | One task's handoff records and timeline (`?task=`), and one record that moves the task to the receiving bot |
| `/window/deferred` | `GET`, `POST` | The window secret (ADR 0069) | The deferred queue, and one enqueue, promote, cancel, or remove; a promotion runs the task now under its own ceiling |
| `/window/memory` | `GET`, `POST` | The window secret (ADR 0069) | The live memory entries (a `text` query filters), and one add, pin, unpin, edit, or forget |
| `/window/reviews` | `GET`, `POST` | The window secret (ADR 0069) | The review assignments waiting for the signed-in account, and one approve or changes decision; an approval cites the evidence hash |
| `/collaboration/peer-requests` | `GET`, `POST` | The window secret (ADR 0069) | The tokens this hub holds for paired installations, and one `ask` that signs an `access.request` to the peer named by fingerprint |
| `/collaboration/requests` | `GET`, `POST` | The window secret (ADR 0069) | The access requests an account asked for or was asked, and one change: `request` (kind, scope, summary, reason, provider/models for a provider) or `answer` (one of six decisions, with the caps and lifetime an allowance needs) |
| `/bots` | `GET`, `POST` | The window secret (ADR 0069) | The personas: name, model (empty means the router chooses), instructions, and the switch. The first read creates the installation's own assistant |
| `/teams` | `GET`, `POST` | The window secret (ADR 0069) | The teams and who is in them, and one change: `create` (the slug comes from the name), `add-member` (by account name), `remove-member`, `grant-role` (a role on the team, a project by name, or a machine), or `revoke-role`. An invitation stays on the command line, because it is an email |
| `/vault` | `GET`, `POST` | The window secret (ADR 0069) | What one bot may reach — its own vault, the installation's, and its teams' — and one change: `put` (sealed with the master key), `share` (a move that keeps the ciphertext), or `remove`. **No answer carries a value** (ADR 0038) |

`/providers` is the one write. The credential it takes is sealed with this installation's master key
before the row is written — whichever method holds that key (ADR 0033) — and the answer carries
`has_key` rather than a value or a length, so a page that could show a key does not exist. An empty
`api_key` keeps the stored one only on a same-host edit; moving to a different host requires the key
again and clears stored headers (ADR 0070). A save is refused with the sentence the chat path would
have given later: `https` or loopback, at least one model, and a key whenever the endpoint is remote.

Nothing is restarted by a save. A chat request from the window names `auto`, and the router reads
the provider rows for every such request (ADR 0036), so the next message uses what was saved.

A model the window's picker chose travels in **`x-aerie-model`**, and is honoured only from the window
(loopback plus its per-launch secret, ADR 0069): it is applied as a pin for that call and every other
routing rule still runs, so it is a request and not a way around a grant, a residency requirement, or
a budget. A model in the *body* still selects no destination (ADR 0013).

## Capabilities per machine

`aerie-hub machine capability grant <id> <name>` adds a capability to what one
machine is sent in `Welcome`; `revoke` removes it and `list` shows it. The
baseline is always there and nothing else is unless it was granted. Both actions
are audited, and both print a line that says whether the change widens or narrows
what that machine may do. A storage read that fails falls back to the baseline,
because a session with no extra capability is the safe direction.

## Certificates

`aerie-hub pki show` prints the private CA certificate and one line per enrolled
machine with the certificate it holds and when that expires. `pki issue
--machine <id> --san <name>` writes a client certificate and its key to files
with mode `0600`, and the key is never printed. An issued certificate lives for
30 days; `pki renew` gives 90 days and refuses a machine whose certificate is
revoked. The CA key stays in the store, encrypted with the master key.

`serve --tls-cert --tls-key --client-ca` is the listener half: TLS 1.3 with a
required client certificate from that CA.

## Integrity of an agent

The heartbeat carries the agent's own binary hash. The hub stores the first value
in `machines.integrity_hash` and compares later ones. A difference quarantines
the machine, which keeps the session for a cancel and stops dispatch. The hub
logs both hashes, and the row survives a restart, so a machine that goes back to
an older binary is not silently trusted again.

## Machines

`aerie-hub machine list` prints one machine per line, tab-separated: identifier,
status, host name, operating system, and architecture. `--json` prints one object
per line with the same fields, so a script and the UI read the same facts without
parsing a table.

## Quarantine

`aerie-hub machine quarantine <id> --reason <text>` moves a machine out of
service. The listener keeps the session open, so a cancel and a heartbeat still
travel, and it dispatches no new job. `aerie-hub run` refuses with
`policy_denied` before it queues, so a caller learns at once. `machine
unquarantine <id>` puts it back at `active`. Both actions reach the audit log.

Quarantine is the response to a machine whose integrity hash does not match, and
to any machine that an operator does not want to use until it is understood.

## The job queue

`aerie-hub run` writes a `queued` row and polls it. The listener asks the store
for the oldest queued job for each connected machine on a 200 ms tick, sends
`job.start`, and stores the output and the exit that come back.

The queue is the database and it belongs to the listener. The command line asks
over the admin channel; it never opens the store.

An approval class is refused before the job is queued. The agent refuses it too,
as a second check.

## Cancellation

A job that has not started ends inside `cancel`: the hub has the row, there is no
process to stop, and a request flag alone would leave it in the queue for the
dispatcher to hand over when the machine came back. It becomes `cancelled` with a
reason and never reaches a machine.

A running job is a request. `cancel` sets `jobs.cancel_requested`, the listener
sends one `job.cancel` and clears the flag, and the agent kills the process group
and reports the exit. The job ends as `cancelled` and a waiting `run` exits with
the `cancelled` code.

`aerie-hub run` waits for the job's own timeout plus thirty seconds. When that
deadline passes, it cancels the job before it returns, and the message says
whether the cancel succeeded — a caller told "timed out" must not leave work that
will still run.

A job timeout is not a cancel: when the agent's own deadline stops the process it
records `failed`, because a hung job and a deliberate stop are different facts.

## Provider request broker

Every model call goes through one broker per provider instance, keyed by the
provider and the stored key identifier. A semaphore of one serializes admission,
a token bucket paces the calls, and a bounded queue turns a stampede into a
`busy` answer instead of an unbounded wait. A 429 quarantines one key, never the
pool.

The provider client that calls it lands in Phase 3.

## Open items

- A remote control channel, for a command line that is not on the hub.
- A Ctrl-C in `run` does not request a cancel yet.
- The orchestrator loop.
- The OpenAI-compatible API.
- The UI server.
