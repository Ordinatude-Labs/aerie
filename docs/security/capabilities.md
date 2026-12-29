# Capabilities and risk classes

Status: current as of 2026-12-22, internal review only; no external review yet.

The agent has no hidden features. Every tool names a capability. Every action has a risk class. The policy engine combines the two.

Parent: [docs/README.md](../README.md).
Design source: [7.10 Capabilities, destructive actions, and anti-rogue controls](../plan/implementation-plan.md#710-capabilities-destructive-actions-and-anti-rogue-controls).

## Capability set

The code lives in `aerie-policy`, module `capability`.

| Capability | Default | What it permits |
|---|---|---|
| `sys.metrics` | on | CPU, memory, disk, load, uptime, integrity hash |
| `proc.exec.read` | on | Read-only commands from the classifier |
| `proc.exec.write` | off | Commands that change state inside a root |
| `proc.pty` | off | Interactive terminal in a sandbox profile |
| `fs.read` | on | Read inside an allowed root |
| `fs.write` | off | Write and patch inside an allowed root |
| `net.egress` | none | Network access for a job |
| `pkg.install` | off | Install, remove, or upgrade a package |
| `svc.manage` | off | Start, stop, enable, or disable a service |
| `sys.power` | off | Shut down, reboot, sleep, hibernate |
| `creds.read` | off | Read a credential store or a key |
| `persist.change` | off | Change autostart, cron, a service, the registry, a profile |
| `fs.persist.manage` | off | Write `authorized_keys` or a shell profile |
| `ui.screenshot` | on | Capture the screen or one window |
| `ui.audio_capture` | off | Record audio during a capture |
| `ui.video_capture` | off | Record video during a capture |
| `ui.clipboard_read` | off | Read the clipboard |
| `ui.clipboard_write` | off | Write the clipboard |
| `ui.input_events` | off | Observe app-level events. Never a key logger. |
| `agent.admin` | off | Rotate the secret, change policy, update, uninstall |

The effective set is the intersection of the owner grant, the machine grant, and the global policy. A grant cannot add a capability that another layer removed. Test: `capability::tests::intersection_never_adds`.

## Risk classes

| Class | Example | Approval |
|---|---|---|
| `R0` read | `cat`, `ls`, `git status`, `ps` | Policy mode decides |
| `R1` write | Edit a file inside a root, run a formatter | Policy mode decides. `ask_writes` asks. |
| `R2` destructive | Delete outside a root, change a mode, install a user package | Always a per-action approval |
| `R3` critical | `sudo`, disk change, service change, boot change, firewall change, credential access, persistence | Always an approval plus step-up |

A policy mode controls only R0 and R1. `mode::tests::destructive_classes_never_depend_on_the_mode` proves that a mode call for R2 or R3 is an error, and `engine::tests::allow_all_does_not_allow_a_destructive_action` proves that `allow_all` cannot skip the floor.

## Classification rules

The classifier is a first pass. The control is the mode plus the approval.

- A read-only binary from the allowlist is R0 only when every flag is on its allowlist; an unknown flag, or a flag that writes a file or runs another command, is R2. `env` is classified by the command it wraps, and a leading `NAME=value` assignment makes the action at least R2. A `date` or `hostname` operand that sets the clock or host name is R2.
- `git` takes the class of its subcommand. An R0 subcommand is not flag-allowlisted: `--output`, `--ext-diff`, and `--textconv` make it R2, a global option before the subcommand makes it R2, and a protected path in its arguments makes it R3.
- A delete inside an allowed root is R1. The same delete outside a root is R2.
- `sudo`, `doas`, `pkexec`, and `su` are R3.
- An interpreter with `-c` or `-Command` is R3.
- A system package manager is R3. A user package manager is R2.
- A service, firewall, power, disk, or persistence command is R3.
- An unknown binary is R2.
- A shell string with an operator is at least R2. A substitution or a redirection is R3.
- A hard deny pattern stops the action and no approval overrides it. A refused `env -S` string is scanned for a hard-deny suffix, so `echo rm -rf /` is conservatively hard-denied even though it only prints the text.

An uncertain classification goes to R2. The design never guesses in the unsafe direction.

## Hard deny list

The list is in `crates/policy/src/classifier.rs`. A hard deny is non-overridable from a remote session. The list covers a root delete, a filesystem create, a block-device write, a fork bomb, a permission change at the root, and a disable of the agent.

A prefix match requires a word boundary. `rm -rf /opt/data` is not a match for `rm -rf /`. A root delete is a separate check.

## Gaps for later phases

- The capability grant table is in the schema plan, not in the Phase 0 migration.
- The per-machine and per-user grant UI lands in Phase 4.
- The Windows and macOS classifiers land with their platforms. FreeBSD is not a supported platform ([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)).
- `ps e` and `ps eww` can print other processes' environments at R0; the classifier does not redact them.
- A repository in a writable allowed root can hold `.git/config` or `.gitattributes` that make an R0 `git status` or `git diff` run helpers (`core.fsmonitor`, `diff.external`). The classifier treats that as accepted residual risk and does not inspect repository config.
