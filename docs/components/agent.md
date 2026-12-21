# Agent

Status: partial. The local runner, the policy gate, and the locked file operations work. The hub transport, terminals, and egress control are open.

The agent is a single binary on each machine. It runs jobs and terminals, reads and writes files, and applies the local policy. It is built and tested on Linux and Windows. FreeBSD is **not a supported platform** in this version ([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)): no host here can build or run it, and the sandbox, the egress namespace, the container runtime, and the display backend are Linux features. macOS has no machine and is not proven. Linux is the platform the suite runs on; Windows has been built, initialised a store, passed `doctor`, and run the suite (rows 107-109, 114, 398), including the native desktop window opening its first-run wizard on Windows 11. The parts that need a Unix descriptor, a Unix file mode, or a Linux security module say so at run time instead of failing to compile.

Parent: [docs/README.md](../README.md).

## Design source

- [7.2 Agent crate](../plan/implementation-plan.md#72-agent-crate)
- [7.14 Approved persistence changes](../plan/implementation-plan.md#714-approved-persistence-changes)
- [7.25 Direct LAN connections with mutual TLS](../plan/implementation-plan.md#725-direct-lan-connections-with-mutual-tls)
- [7.48 Audit response](../plan/implementation-plan.md#748-audit-response-2026-10-25)
- [7.49 Findings from the Phase 1 build](../plan/implementation-plan.md#749-findings-from-the-phase-1-build)

## Command line

| Command | Effect |
| --- | --- |
| `aerie-agent check` | Checks the config, the data directory mode, and the policy bundle. Stops at the first fault with a code. |
| `aerie-agent doctor [--json]` | Runs all 7 checks and prints every finding with a fix. Exits 1 when one failed. |
| `aerie-agent explain -- <argv>` | Prints the classification and the decision. Runs nothing. |
| `aerie-agent run -- <argv>` | Classifies, authorises, runs, and records the job. |
| `aerie-agent enrol --hub <url> --token-stdin` | Spends a one-time token and writes the identity file. |
| `aerie-agent connect` | Keeps a session open to the hub and reconnects forever. |
| `aerie-agent panic --reason <text>` | Engages the local kill switch. No hub and no network. |
| `aerie-agent resume` | Releases the local kill switch. |

`run` also takes `--timeout` in seconds, default 300.

## Integrity

The agent hashes its own executable once at start and sends that hash in every
heartbeat. The hub records the first value it sees and compares the rest. A
mismatch means the binary changed under the service, so the hub logs both hashes
and quarantines the machine: the session stays open for a cancel and a
heartbeat, and no new job is dispatched.

## The roots guard

A job may only run in a directory that the config allows. Before the process
starts, the agent canonicalises the working directory and every root, then
requires the directory to equal a root or sit under it. The comparison is by
path component, so `/srv/app` does not allow the sibling `/srv/app2`, and a
symlink or a `..` part cannot leave a root. An empty root list refuses every
job, because a guard that fails open is not a guard.

The job then runs in that directory. Before this, the runner used the first
allowed root whatever the hub asked for, so `--cwd` was a flag with no effect.

The same check covers a file path that the file tool will write. It allows a
path that does not exist yet when its parent is inside a root, and it refuses a
link that does not resolve.

## Network allowlist

A job whose policy is `allowlist` gets rules and nothing else. `network_allowlist`
in the config names the addresses and the ports, and the agent applies a
drop-by-default ruleset inside the job namespace before the process starts: no
rules, or a half list with addresses but no ports, refuses the job instead of
running it.

## Terminals, file browsers, and the desktop surfaces

All of them are off by default. A terminal can run commands, a file browser can
read the host, the clipboard holds what the person last copied, input injection
drives whatever has the focus, and a recorder captures the screen or the room. So
an operator turns each one on per machine: `clients.pty`, `clients.files`,
`clients.clipboard`, `clients.input`, `clients.audio`, `clients.video`. The doctor
reports the choice and warns when any is on.

Each surface is one command with one audit row that never holds the content:
`capture` names the frame, `clipboard` names the size and the hash, `input` names
a summary of the action, and `audio` and `video` name the duration, the size, and
the hash. The [screenshot and media page](../security/screenshot-and-media.md)
says what each one is proved against.

## Limits

`no_new_privs` is applied by `setpriv --no-new-privs` in front of the wrapper, so
it covers the whole tree. When `setpriv` is missing the job is refused rather
than run without the control, and the doctor says which of the two happened.
The rlimits are set by the constant `ulimit` script.

Landlock is applied by a re-exec: the runner places `aerie-agent sandbox-exec`
inside the namespace and `setpriv` chain, that process builds the ruleset and
applies it, and the job replaces the process, so the restriction cannot be
dropped. Read and execute are allowed under the allowed roots, read and write
where a job may write, and system libraries and `/dev` are allowed so an ordinary
command can start. Everything else is denied. Exit code 126 means the ruleset was
not applied and the job did not run.

Seccomp is a deny list, not an allow list, because a deny list cannot stop a job
from starting and a wrong allow list breaks every job in a way that is hard to
diagnose. It returns `EPERM` for `ptrace`, the process memory calls, mount and
namespace changes, `bpf`, `perf_event_open`, `userfaultfd`, the keyring calls,
module loading, kexec, reboot, swap, `acct`, `quotactl`, and `syslog`. `clone3`
returns `ENOSYS` rather than `EPERM`, because glibc uses it for threads and only
falls back to `clone` on that error.

Exit 125 means the seccomp filter did not install, distinct from 126 for Landlock,
and the job does not run in either case. `enforcement()` reports `Full` only when
Landlock, `setpriv`, and seccomp are all available, and `Partial` with the reason
when one is missing, so the doctor never claims a control this build cannot show.

## Job audit

Every job writes to the audit chain: `job.started` before the process starts,
`job.finished` with the status and the exit code, and `job.refused` when the
policy refuses it. A failure to write the start row fails the job, because a job
that runs with no record must not run. A failure to write the finish row is
logged and the job keeps its own outcome, because the work is already done.

The argument vector is not in the audit detail. It can carry a secret, so the
row keeps its length and the risk class.

## Certificate renewal

When a client certificate is within seven days of expiry, the agent asks the hub
for a new one over the session it already has. The hub answers only for an
active machine, so a revoked machine cannot renew. The agent writes
`client.crt.pem`, `client.key.pem`, and `client.not_after` at `0600` and updates
its identity. The first certificate comes from `aerie-hub pki issue`.

## Terminals

A terminal is off unless `clients.pty` is set. When it is on, the command goes
through the same gate as a job: the roots guard, the policy classification, and
then `no_new_privs` with the job namespace and a clean environment. An R2 command
needs an unconsumed signed approval for the exact command on that machine, and R3
is refused with no approval path. `pty.open` and `pty.close` are audited with the
argv length, the working directory, the risk class, and the duration. Keystrokes
and output never reach the log.

An R2 command needs `proc.exec.write`, which a machine receives only through
`aerie-hub machine capability grant`. A shell is the normal case: grant it, issue
an approval for the exact command line, and the terminal opens.

Raw mode is on for the local terminal, so full-screen programs draw and typed
characters do not echo twice. The guard restores the saved attributes in `Drop`,
so an error or a panic leaves the terminal usable, and a pipe skips raw mode so a
script still works.

An approval travels with the request as a signed grant over the grant id, the
machine, the action hash of the argument vector, and the expiry. The agent
verifies it with the hub key, so a separate data directory works. It refuses a
grant for another machine, an expired grant, a bad signature, and an id it has
already seen: the used ids live in `used-grants` at mode `0600`, append-only, so
a replay on the same machine is refused too.

## Files

`FileRead` and `FileWrite` travel over the authenticated session. The guard runs
before anything else, so a path outside the allowed roots returns a refusal with
no bytes and no audit row. A read is capped at 1 MiB. A write goes through the
locked atomic replace, creates a new file at `0600`, and keeps the mode of one
that exists. The `file.write` audit row is written before the file, so a row that
cannot be recorded refuses the write.

## Orphans

The job runs in its own process group. When the leader exits, the agent looks for
survivors in that group on Linux through `/proc`, kills them, logs how many, and
writes a `job.orphans_killed` row. The job keeps the leader's exit status: a
command that started a daemon and returned zero did exit zero, and the row is
what records the leak. On Windows the job object owns the tree, so the check is
not needed there.

## Transport

The agent dials its hub over a WebSocket. `ws://` is accepted only for loopback,
because a plaintext connection on a real interface exposes the machine secret.
`wss://` uses TLS with the public root store, which is what `tailscale serve`
presents: a `*.ts.net` certificate from a public authority.

With `hub_ca` set, the agent trusts only the certificates in that file and never
the public roots, which is what a direct LAN hub with its own CA needs. The two
sources never mix: a private CA that fails to load stops the agent rather than
falling back to the public roots.

The hub listener is loopback by default. Behind `tailscale serve` the tailnet
terminates TLS and forwards to loopback. A private CA, a client certificate, and
mutual TLS are not built yet; see
[docs/operations/direct-lan.md](../operations/direct-lan.md).

## Modes

`mode` is `standard` or `hardened`. Standard is the default and keeps the rules
that the flags carry. Hardened refuses four settings, because a dedicated
unprivileged user does not need them:

| Setting | Hardened requires |
| --- | --- |
| `egress` | `netns`. A job with the host network reaches the hub and the tailnet. |
| `data_dir` | Set, so the identity and the job output live under a private directory. |
| `allowed_roots` | Not empty, and not `/`, `/root`, or `/home`. Name the project directory. |
| the user | Not root. The service user is dedicated and unprivileged. |

The refusal names the setting and the fix, and it happens before anything runs,
so a misconfigured hardened agent never starts. The doctor reports the mode and
the four checks, so an operator can see which line broke the start.

## The persistence guard

`persist.paths` lists the files that decide what runs later. The agent records a
private copy of each and puts the copy back when the live file differs or is
gone. Three things run the check: a watch task on a `persist.interval_secs`
timer (default 5, `0` turns the watch off) for as long as the agent serves, the
check after every job, and `aerie-agent persist check` on demand. Every change
writes a `persist.reverted` audit row; a row the watch wrote carries
`"watcher": true`, so a reader can tell which of the three found it.

A change that the owner approved is not reverted. The agent reports each changed
path and hash to the hub, `aerie-hub persist approve` issues a grant bound to that
path and that hash, and the agent verifies it against the key it pinned before it
makes the live content the baseline and writes `persist.approved`. The grant is
single use. The timer is still a poll and not an inotify watch, and an approver
sees a hash and not the content; the page
[docs/security/persistence-guard.md](../security/persistence-guard.md) states both
limits.

## The local kill switch

`aerie-agent panic` writes one file in the data directory, mode `0600`. While the
file is there, the agent refuses every job and cancels the ones it is running,
whatever the hub asks for. The switch needs no hub, no session, and no store, so
it still works when the network does and the database do not.

The reason is required and is stored with the time it went in, because the next
person to look at the machine is often not the one who stopped it. `resume`
removes the file; the doctor reports an engaged switch as a warning.

A job that the switch refuses is recorded by the hub as `failed` with no exit
code, and a job that it cancels is recorded as `cancelled`. The first is
indistinguishable from a crash in the job row, and the agent log carries the
reason. A distinct status lands with the UI work that has to draw it.

## The doctor

`doctor` is the report that `check` cannot give. `check` stops at the first
fault, because a start must not continue on a broken config. `doctor` keeps
going and reports every check, its state, and a fix. The checks are:

| Check | Passes when |
| --- | --- |
| `config` | The config file parses. |
| `config-values` | The hub URL uses `wss://` or loopback, and no root is empty. |
| `data-directory` | The directory exists with mode `0700`. |
| `identity` | The identity file is present, mode `0600`, and it loads. |
| `egress` | The probe cannot open a socket inside the job namespace. |
| `roots` | Every allowed root exists. |
| `policy-bundle` | The embedded bundle parses, and it prints the version and the hash. |

A warning does not fail the run: an unenrolled machine and a missing root list
are decisions the operator may have made. See
[docs/operations/doctor.md](../operations/doctor.md).

## The job runner

The runner takes an argument vector. It never takes a shell string, so there is
no second parse and no quoting to get wrong.

The order is fixed:

1. The classifier assigns a risk class. A hard deny stops the job here.
2. The engine decides on the class and the capability. A class that always needs
   an approval is refused, because this build has no approval channel. The
   refusal is a `PolicyDenied` error and no row is written.
3. The agent records its own machine row when it is not known yet, then creates
   the job row with the real risk class.
4. The process starts in its own group. The environment is cleared and holds
   only `PATH` and `HOME`.
5. The output streams to the store as it arrives. A timeout kills the whole
   process group.
6. The job row takes the final status, the exit code, and the signal.

The agent never passes its own secret or a provider key to a job.

## Containers

`crates/agent/src/container.rs` runs a job inside a container when the hub asks for
one. The agent owns the runtime (`podman` preferred, `docker` accepted) and the image
allowlist, so a request for an image the operator has not named is refused on the
machine, with the image and the config key in the message.

The container replaces the process wrappers rather than stacking on them: `unshare`,
`setpriv`, Landlock, and the `ulimit` script do not exist inside an arbitrary image,
and the container's own flags carry the controls — `--network none`, `--cap-drop ALL`,
`--security-opt no-new-privileges`, `--memory`, `--cpus`, `--pids-limit`, one bind
mount for the working directory, and `--userns=keep-id` so files stay owned by the
agent's user.

Two refusals protect the agent itself. A working directory that holds the agent's data
directory is refused, because the mount is writable and the machine's identity, its
pinned approval key, and its local store live there. An image outside the allowlist is
refused before a job row says the work began. The
classifier still sees the argument vector, so the risk class and the approval are
unchanged; the agent's `egress` setting has no effect on a container job, which never
has a network.

A cancel or a timeout kills the process group and then removes the container by
identifier, because a rootless runtime can outlive its client.

See [containers.md](../operations/containers.md).

## Output storage

The first 256 KiB of each stream stays in the row. Beyond that, the bytes go to
a per-job file and the row keeps the offset and the chunk hash. One spilled
stream is capped at 64 MiB, and the oldest bytes are dropped first. A chunk is
never split across the boundary, so a row is either inline or spilled.

Two things the offset means, because both were once false. It is the chunk's
start in the file *as the file is now*, so a trim moves every recorded position
back by what it removed, and a chunk whose bytes the trim removed keeps no
offset at all. And the bytes are flushed before the append returns: a reader
that opens the file after a chunk arrives sees that chunk, rather than racing
the file's write buffer. A chunk is never fsynced, so this is visibility and not
durability.

The value of the whole stream is a hash chain over the chunk hashes. The chain
can extend as chunks arrive, so the agent does not hold the whole stream in
memory.

## File operations

A file write takes an exclusive lock, compares the expected hash under the lock,
writes a temporary file in the same directory, syncs it, and renames it over the
target. A stale hash fails the write and leaves the file unchanged. A symbolic
link target is refused, so a write cannot escape an allowed root through a link.

## The connection to the hub

The agent dials out, so no port is open on the machine. The credential is an
`Authorization` header on the upgrade. The identity file holds the machine
identifier and the secret, is written with mode `0600`, and is refused on load
when another user can read it.

A session sends a heartbeat every interval that the hub asks for. A broken
session is retried forever with exponential backoff and jitter, capped at 60
seconds. A refusal from the hub is not retried, because a refusal does not get
better.

## A job from the hub

`job.start` arrives on the session. The agent runs the same runner that a local
`run` uses, and reports `job.started`, `job.output`, and `job.exit` as it goes.
The job runs in its own task, so the heartbeat continues and the socket stays
writable.

The local store keeps the same job under the same identifier, so an operator can
read the output on the machine as well as at the hub.

Chunks are numbered per stream, because the store refuses a chunk that skips a
number and two interleaved streams cannot promise contiguity on one counter.

## Egress

A job starts inside a network namespace with loopback only, through `unshare`.
The classifier sees the real vector; the wrapper is added after the decision. A
probe at start re-execs the agent binary inside the namespace and tries a TCP
connect, and a probe that reaches the network makes the agent refuse every job.
`egress: "off"` is for development and is logged.

## Cancellation

A `job.cancel` looks the job up in the running set and flips a watch channel. The
runner kills the process group and reports the exit with a signal. A job that is
already gone is reported as `landed: false`, so a cancel that found nothing is
visible in the log.

A timeout records `failed`; a cancel records `cancelled`.

## Open items

- Terminals.
- The network namespace and the nftables default deny.
- The approval channel, which turns the current refusal into a signed grant.
