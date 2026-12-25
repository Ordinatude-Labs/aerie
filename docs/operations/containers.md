# Containers

A job can run inside a container instead of as a process on the machine. The hub
asks; the agent decides. That order matters: the agent owns the runtime and the
image allowlist, so a hub that has been talked into asking for a strange image
still gets a refusal.

## A target is a connected machine

The hub does not send work to a machine because its row says `active`. A row is a
decision — enrolled, quarantined, revoked — and a session is the fact that an agent
is listening now; a machine is a dispatch target only when both hold. A supervisor
restarts a stopped agent within seconds, so a task, a schedule, or a webhook waits
up to five seconds for that session before refusing, while a person's Start on a
bot's computer does not wait and is refused at once. Either refusal names the
cause: an active row with nothing connected says no agent is connected and what to
start, rather than queueing a job nobody reads until its timeout.

## Turning it on

Containers are off until the agent names an image. In the agent config:

```json
{
  "containers": {
    "runtime": "podman",
    "image": "docker.io/library/alpine:3.20",
    "images": ["docker.io/library/alpine:3.20", "docker.io/library/debian:12"],
    "memory_mb": 512,
    "cpus": 1.0,
    "pids": 128
  }
}
```

| Field | Meaning |
| --- | --- |
| `runtime` | `auto`, `podman`, or `docker`. `auto` prefers `podman`, because a rootless runtime needs no daemon and no `docker` group. |
| `images` | The allowlist. A job that names another image is refused **by the agent**, before anything starts. Pin each entry to a digest — see below. |
| `image` | The image a job gets when it asks for a container and names no image. It must be in `images`. |
| `memory_mb`, `cpus`, `pids` | The limits passed to the runtime. The defaults are 512 MiB, one core, and 128 processes. |

`aerie-agent doctor` reports which runtime it found and which image it will use,
or the reason it will refuse every container job.

The image must already be on the machine. Aerie never pulls one for a job: a pull
is a network fetch of unreviewed content, and it would happen while nobody is
watching.

## Pin the digest

A tag is a name a registry may move. A digest is the image. Ask the agent for the
local image's digest-qualified reference and paste it into `images`:

```
aerie-agent --config /etc/aerie/agent.json image docker.io/library/alpine:3.20
docker.io/library/alpine:3.20@sha256:d9e853e8...
```

The allowlist entry is what runs, so:

- A job that asks for `alpine:3.20` gets the pinned digest. The tag it typed is a
  way to name the entry, not a way to reach another image.
- A job that asks for a different digest is refused. Substituting the pinned one
  would run an image the caller did not name.
- `aerie-agent doctor` warns about every allowlist entry that is not pinned.

Pinning by digest only helps if the image is already local. The agent does not
check that the local image still matches the digest at run time — the runtime does,
because it resolves the reference.

## What a container job gets

- `--network none`: a private network namespace with no interface and no route
  out. The only interface inside is the loopback.
- `--cap-drop ALL` and `--security-opt no-new-privileges`.
- `--memory`, `--cpus`, and `--pids-limit` from the config.
- One writable bind mount: the job's own working directory, at the same path, so
  the command's arguments keep their meaning. No other host path is visible.
- `--userns=keep-id` on podman, or `--user <uid>:<gid>` on docker, so files the
  job writes stay owned by the agent's user instead of root.

The process wrappers that a normal job gets — the egress namespace, `setpriv`,
Landlock, the `ulimit` script — are **not** applied. The container is the
boundary, and those tools do not exist inside an arbitrary image. The agent's
`egress` setting therefore does not affect a container job.

## The network

A container has no in-between: it either has no interface, or the runtime's own.
So the network is one of two, per job:

| `--network` | What the container gets |
| --- | --- |
| `none` (the default) | `--network none`: a private namespace, no route out. |
| `egress` | The runtime's default network — the machine's own egress. Everything else the container guarantees is unchanged: no capabilities, no new privileges, the same limits. |
| `allowlist` | **Refused.** "These hosts only" is a rule a namespace inside the container would have to make, and an arbitrary image cannot be given one. The refusal names the two that work. |

A bot's own policy (`off`, `allowlist`, `on`) is sent the same way: `off` is
`none`, `on` is `egress`, and a bot set to `allowlist` is refused in the
container step rather than quietly given the whole network.

The risk class and the approval still apply. The classifier sees the argument
vector before the container runs, so an R2 or R3 action still needs its
per-action approval, and the approval is bound to the exact command.

## What a rootless runtime needs

A rootless `podman` needs three things that are not part of podman, and each one fails with a different
sentence. They are worth knowing because the first failure looks like a broken product and is a missing
package:

| Missing | The sentence | The fix |
| --- | --- | --- |
| `newuidmap` and `newgidmap` (the `uidmap` package) | `command required for rootless mode with multiple IDs` | Install `uidmap`; the subuid and subgid ranges are usually already in `/etc/subuid` and `/etc/subgid`. |
| A mount program where the kernel's overlay driver cannot work — an **ecryptfs**, ZFS or NFS home | `'overlay' is not supported over ecryptfs, a mount_program is required` | Install `fuse-overlayfs` and set it in `~/.config/containers/storage.conf` **under `[storage.options]`**, not under `[storage]`. |
| `slirp4netns` (podman 4; passt on newer) | `could not find slirp4netns, the network namespace can't be configured` | Install `slirp4netns`. Only a job with a network needs it: `--network none` works without it. |

`~/.config/containers/storage.conf` for an ecryptfs home, in full:

```toml
[storage]
driver = "overlay"

[storage.options]
mount_program = "/usr/bin/fuse-overlayfs"
```

`scripts/container-network.sh` skips, loudly, when the runtime or the image is not there, so a host
without any of this still has a green gate and a sentence saying the container steps did not run.

## Asking for one

```
aerie-hub run --machine <id> --cwd /srv/work --container -- date
aerie-hub run --machine <id> --cwd /srv/work --container docker.io/library/debian:12 -- date
aerie-hub run --machine <id> --cwd /srv/work --container --network egress -- cargo fetch
aerie-hub task add "nightly" --machine <id> --cwd /srv/work --container -- /usr/bin/make
aerie-hub schedule add nightly --every 3600 --machine <id> --cwd /srv/work \
  --container -- /usr/bin/make check
```

`--container` with no value asks for the agent's default image. With a value it asks
for that image, and the agent refuses it unless the value is in `images`.

A scheduled container job is the case this exists for: the hub's serving process fires
the schedule, the agent runs the image, and no computer has to be open.

## Refusals

| Situation | What happens |
| --- | --- |
| The agent has no `containers.image` or an empty `images` list | The job fails with "this agent runs no containers". |
| The runtime named in the config is not on the path | The job fails and names the binary. |
| The requested image is not in `images` | The job fails, and the message names the image and the config key. |
| The network policy is `allowlist` | The job is refused: a container has no interface or the machine's own, and `--network none` or `egress` are the two that work. |
| The working directory would expose the agent's data directory | The job is refused, because the container would be able to read the machine identity, the pinned approval key, and the local store. |

## Stopping one

A cancel or a timeout kills the process group as usual, and then removes the
container by the identifier the run wrote down. A rootless runtime can leave a
container running when its client is killed, so the removal is not optional.

## A bot's computer

A bot has a computer, and it is a container that outlives the call that started it
(ADR 0045). The window's **COMPUTER** panel starts and stops it, and the same two
actions are on `POST /bots/computer` with `{"name": ..., "action": "start"|"stop"|"status"}`.

The states are `asleep`, `starting`, `awake`, and `stopped`:

| State | What it means |
| --- | --- |
| `asleep` | Never started, or a start that the hub stopped before the machine answered. Starting one is the next action. |
| `starting` | The hub asked and is waiting for the machine. This is a state on purpose: the answer comes from the agent, and a row that said `awake` before anything answered would be a lie the window repeats. |
| `awake` | The machine answered with a container identifier, and the container is running. |
| `stopped` | It ran and was stopped, or the machine refused the start. The same next action as asleep, said honestly. |

**Starting.** The route writes `starting`, asks the machine through the admin
channel (`container_start` → the agent's `container.start`), and writes `awake`
with the container's identifier and the start time **only when the machine
answered with a running container**. A refusal — no runtime, an image outside the
allowlist, an `allowlist` network policy, a workspace outside the agent's roots —
is written as `stopped`, with no container identifier, and the machine's sentence
is shown in the panel. A hub with no connected machine refuses before it writes
anything, and the bot stays as it was.

**Stopping.** The route asks the machine to remove the container by the identifier
the start reported, and writes `stopped` with no identifier only after the machine
confirms. If the machine cannot be reached the row is left as it is: a stop that
was not confirmed must not claim to have happened.

**The container.** It is started by `aerie-agent` through the same
`container::launch` a job uses, so it has the bot's workspace as its one mount, the
bot's network policy (`off` → `--network none`, `on` → the runtime's own network,
`allowlist` refused), the image allowlist, and the same capability, privilege,
memory, CPU and process limits. Its command is a `sh` loop, because the computer is
the box and tool calls bring their own work. It has no timeout: it lives until a
stop.

**Reconciliation.** A machine reboots, and a row is a claim about a machine. When
the hub starts it waits for an agent to connect and then asks each `awake` row's
machine whether the container is still running; one that is gone becomes `stopped`
(and its identifier and start time are cleared). A row left in `starting` by a hub
that stopped before the answer becomes `asleep`, because nothing will ever answer
it. The write is conditioned on the state and identifier that were checked, so a
computer started while the check was in flight is not stopped by a stale answer.

`scripts/container-lifecycle.sh` proves the machine path on a real machine: it
starts a hub and an agent, asserts the standalone listener refuses the keyless
window routes, then sends the same `container_start` and `container_stop` requests
the window route sends on the admin channel, asks the runtime whether the
container is running, then stops it and asks again. The `POST /bots/computer`
row handling is covered by the hub tests. Like `scripts/container-network.sh` it
skips, loudly, when the runtime or the image is not there.

## What is not built

- An image pull, and an image signature check. A pin is a digest in the allowlist;
  nothing verifies who built the image behind it.
- Per-job volume mounts beyond the working directory, a read-only root
  filesystem, or a custom seccomp profile.
- A container per job on Windows. The flags are built from a Unix identity, and
  the removal path assumes a Unix runtime.
- A queue of container jobs per machine. Two jobs that ask for a container run at
  the same time, and the runtime's own limits are the only bound.
- A container per job on a machine that has to pull the image first: the image must
  already be there.
