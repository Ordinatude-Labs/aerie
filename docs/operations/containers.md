# Containers

A job can run inside a container instead of as a process on the machine. The hub
asks; the agent decides. That order matters: the agent owns the runtime and the
image allowlist, so a hub that has been talked into asking for a strange image
still gets a refusal.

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
