# 0045: The assistant works in its own container, and the host is a privilege

Status: accepted.

Parent: [docs/README.md](../README.md).

## Context

ADR 0044 made a tool call a gated action and gave the person a card with four answers. The owner then
drew a line that changes where the gate belongs:

> The agent should be able to execute commands in its own container without permissions. That machine
> is a sandbox and isolated from the user's work.

That is the right line, and the agent already has the box. `agent/container.rs` runs a job in `podman`
or `docker` with `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, memory, CPU and
PID limits, one writable bind mount for the job's own working directory, and a `--userns=keep-id` so the
files stay owned by the agent's user. The image allowlist and the runtime are the operator's.

Asking for permission before every command *inside* that box is friction with no safety: the blast radius
is a container the assistant already owns, and a person clicking "allow" a hundred times learns to click
it without reading. Permission that means nothing is worse than no permission, because it trains the
habit that the ones which matter need.

## Decision

**The assistant's work happens in a container. Inside it, it runs without asking. The host is a
privilege.**

A bot has a **workspace**: a container image and one directory on this machine that is mounted into it —
the project the person pointed the bot at. Tool calls default to the container: `run`, `read_file`,
`write_file`, `create_workspace`, `search_files` all act inside it, and none of them raises a card,
because the container *is* the containment.

The gate keeps its three answers and they now apply to a **target**:

| Target | Gate |
|---|---|
| the bot's container | allow — the sandbox is the boundary |
| this machine (the host's own files and processes) | ask, unless granted |
| another enrolled machine | ask, unless granted |
| the network, from inside the container | the bot's network policy: `off` by default, `allowlist`, or `on` |

**A host path is not a container path.** A `write_file` into the workspace is a container write and
needs nothing. A `write_file` onto the host's `~/.ssh` is a host action: it raises the card, and it is
refused outright if the path is outside the machine's allowed roots, because no grant makes a path
legal.

**The container's network is a policy, not a flag.** `--network none` today; `allowlist(hosts)` and `on`
map to a runtime network with the hosts filtered, and the bot's policy is what decides. Default `off`,
because a sandbox that reaches the internet before anybody said so is an exfiltration path.

**Full permissions (ADR 0044) is therefore about the host.** A bot in full permissions answers its own
host and remote requests as allowed; it changes nothing about the container, which needed no permission
in the first place. The mode stays per bot, per session, and off at every start.

*Amended 2026-11-08.* That sentence overreached, and the code did too. Full permissions covers what the
box does **inside** the boundary, and host actions **below R2**. It never covers a destructive (`R2`) or
critical (`R3`) action: those raise the card in every mode, for every bot, because
`aerie_policy::RiskClass::always_needs_approval` says no policy mode changes that and
`aerie_policy::tools::Why::needs_a_person` says the same — both were written before full permissions
existed, and the gate was ignoring them by returning allowed for a full bot before it had classified the
action at all. The gate now classifies the action with the same classifier the machine uses when it
queues the job, records that class rather than a constant `R2`, and lets a full bot through only for a
class that does not need a person. A host `ls` runs without a card; a host `curl` still asks. The
container stays ungated, as above.

**The workspace survives the container.** The container is disposable (`--rm`); the mounted directory is
the work. Removing a bot's container loses no file, and a run that needs a tool the image lacks is a
refusal naming the image rather than a silent failure — installing packages in the image is the
operator's decision, not the model's.

**A bot's computer has a lifecycle, and the window shows it.** The container is not something that
exists only while a tool call is inside it: a bot *has* a computer, it is **asleep** until somebody
spools it up, **awake** while a call can exec into it, and asleep again when it is stopped. The four
states are `asleep` (never started, or stopped and forgotten), `starting` (asked for, not answered),
`awake`, and `stopped` (it ran and was stopped — the same next action as asleep, said honestly for a
computer that has already run).

The state is on the bot's row, beside the image, so the right column can say which it is without
asking a machine. `starting` is a state on purpose: the answer comes from the agent that runs the
container, and a row that said `awake` before anything answered would be a lie the window repeats on
every repaint.

**Amended 2026-11-08.** The lifecycle is now real rather than recorded: `POST /bots/computer`
asks the machine, and the states are written from its answer — `awake` with the container id only
when the machine answered with a running container, `stopped` (with the id cleared) when it refused
or after a confirmed stop, and the panel shows the machine's sentence. A refusal therefore leaves
`stopped`, not `asleep`, which is one place this note narrows the paragraph above: `stopped` also
says "a start was refused", because the person asked and the machine said no. Reconciliation was
added with the same slice: when the hub starts it waits for an agent, asks each `awake` row whether
its container is still running, and moves a row whose container is gone to `stopped`; a row left in
`starting` by a hub that stopped before the answer becomes `asleep`. The container's command is a
`sh` loop, since the computer is the box and tool calls bring their own work.

**The workspace is a name inside one root.** A bot's workspace is stored as a name — `clients/acme` —
resolved against the installation's own `workspaces` directory, not as an absolute path. The reason is
that the root *is* the boundary: a bot may write to the directory it was given, so a stored path of its
own choosing would turn "one directory" into "anywhere the hub's user can write". The name is refused
if it is absolute, if any part is `.` or `..`, if it holds a backslash, a colon or a control character,
and the joined path is canonicalised and compared with the canonical root before anything is created,
so a link left in the way is a refusal rather than a door.

An empty value means the default, derived from the bot's name, which is what a bot created before the
column existed gets and what a bot created from the command line gets. The root is created when the
bot list is read, so every path the window shows is a directory that exists rather than a plan.

**The window enrols the machine it runs on.** A hub that serves only the API cannot run anything: the
agent listener is a second port and a session protocol, and the window had never started one. So the
embedded hub now serves both — the API on one loopback port and the agent listener on another — and
the window writes an agent config, enrols this machine with a one-time token, and keeps
`aerie-agent connect` running for the life of the window. The agent is a separate process on purpose:
the sandbox, the allowed roots and the audit chain are its, and a second executor inside the hub would
be the same controls written twice and drifting apart.

The agent's files live under the installation's data directory (`<data>/agent` for its identity,
`<data>/agent.json` for its config, `<data>/workspaces` for the root it may write under), so one
installation is one machine and removing the directory removes both. A window with no `aerie-agent`
beside it says so in one sentence and still opens: the product is usable with nothing to run commands
on, it simply cannot run them.

**A tool call goes through the admin channel.** The executor is `tools::Admin`: it queues a job on the
machine the way the command line does — the workspace as the working directory, the bot's image as the
container — and polls until the job is terminal, so the result handed back to the model is the machine's
own answer and not this process's guess at one. File reads and writes go the same way, on the machine,
with the path resolved inside the workspace first. That is also why the embedded hub started serving the
admin socket: a hub that can enrol a machine and not ask it for anything is a machine with no work.

**A start needs a machine.** The container runs on an enrolled agent, not in the hub's own process, so
a hub with no enrolled machine refuses a start with that sentence and leaves the bot asleep. Spooling
one up, stopping it, and asking what it is doing are three actions on one route
(`/bots/computer`), separate from the route that writes the whole bot — a control that sent only a
state would otherwise clear the model and the instructions.

**A container has two network states, and one of them is proved.** The container either has no
interface or the runtime's own; "hub only" and "these hosts" are rules a namespace inside the container
would have to make, and an arbitrary image cannot be given one. So the job's policy reaches the
container as `--network none` or as no flag at all, and the two narrowed policies are **refused** there
rather than quietly widened — a bot that asked for three hosts and got the whole network would be the
one failure mode this must never have. `scripts/container-network.sh` runs a real container and reads
`/proc/net/dev` inside it: `lo` alone with the policy off, `eth0` with it on, and a refusal naming the
two that work.

**A bot has a network policy, and it is off.** The container is the boundary, and a boundary with no
network is a boundary with one useful direction: a bot that cannot reach a package registry cannot
install a dependency, and one that can reach anything is not a sandbox. So the policy is on the bot's
row — `off`, `allowlist` with named hosts, or `on` — and every job the bot's tools dispatch carries it.
An allowlist with no hosts reaches nothing, and is refused rather than stored, because a policy that
does what `off` does is a sentence somebody will misread.

## Consequences

- A long job — a hundred commands, a build, a test loop — runs uninterrupted, which was the point of
  ADR 0044's full-permissions mode and is now the *default* for the place work actually happens.
- The card returns to meaning something: it appears when the assistant wants to act **outside** its box.
- The desktop needs a container runtime and an image to be useful as a coding assistant. Without one,
  the assistant says so in one sentence and offers the host target instead — where the card applies.
- The image is a new kind of configuration a person must be able to see and change: a bot's image and
  its workspace directory sit on the bot's row, not in a global setting.
- The workspace directory is host data mounted into a container. Its allowed-root check happens before
  the mount, as it does for any job, so a bot cannot be pointed at `/`.
- A bot shown as `starting` with no agent to answer it stays there until it is stopped by hand. That
  is visible and undoable, which is the property that matters; the alternative was a spinner that
  could not be cancelled.
- `--network none` is the default and the reason a fresh bot cannot reach the internet; the policy is
  the only way to change that, and it is per bot.

## Alternatives considered

- **Gate every command, container or not.** It looks safer and is not: the container already bounds the
  damage, and the card becomes noise that trains the reflex the serious cards depend on.
- **Run on the host by default and use the container for "risky" work.** The default is what runs
  almost every time, so the default must be the box.
- **Let the model install packages into the image.** It would make the assistant self-sufficient and
  make the image unknowable; the image is the operator's contract with the sandbox.
- **One global image for every bot.** Cheaper to explain, and it stops a Python bot and a Rust bot from
  having what they need.

## References

- [0044](0044-the-assistant-acts-through-gated-tools.md): the gate, the card, and the four answers.
- [0015](0015-desktop-container.md): a container is the isolation boundary, and why a desktop's own
  container is different.
- [0004](0004-per-action-approval-grants.md): a grant is per action.
