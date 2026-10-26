# Install

Status: implemented for the hub on Linux. The interactive walkthrough is a
plan and a confirmation; the questions come from flags.

The installer inspects the host, turns the answers into a plan, prints the plan,
and then runs it. It creates the data directory, the owner, the master key, the
recovery key, and the first enrolment token. It refuses to start on a host that
fails a check.

Parent: [docs/README.md](../README.md).

## Design source

- [7.9 Guided installer and Tailscale onboarding](../plan/implementation-plan.md#79-guided-installer-and-tailscale-onboarding)
- [10. Desktop and deployment](../plan/implementation-plan.md#10-desktop-and-deployment)

## Read the plan first

```sh
sudo -u aerie aerie-install --dry-run
```

The plan is an ordered list of steps. Each line is either an action that the
installer runs, marked `run:`, or an action for a person, marked `you:`. The
list that prints is the list that runs, because both read the same plan.

```text
2. Store and owner
   run: create /var/lib/aerie with mode 700
   run: aerie-hub --data-dir /var/lib/aerie store init --owner owner --password-stdin
3. Master key and recovery key
   you: the store step prints the recovery key once: store it offline
   run: aerie-hub --data-dir /var/lib/aerie key status
```

## Run the plan

```sh
aerie-install --apply --yes --password-file /root/owner.password
```

`--apply` needs `--yes`, because a flag that changes a host must be asked for
twice. A command that fails stops the install, and the message names the exact
command line and the exit code. Later steps build on earlier ones, so a partial
run is not a state to continue from.

| Flag | Effect |
| --- | --- |
| `--dry-run` | Print the plan and change nothing. |
| `--apply --yes` | Run the plan. |
| `--password-file <path>` | Read the owner password from a file. The file must not be readable by another user. |
| `--hub-binary <path>` | The hub binary that the store steps run. Default `aerie-hub`. |
| `--data-dir`, `--port`, `--owner`, `--no-tailscale` | The answers. |

The password never travels on a command line. It arrives on the standard input
of `aerie-hub store init` through a pipe, either from `--password-file` or from
the standard input of the installer. The installer refuses to read the password
from a terminal, because a typed password echoes and stays in the scrollback.

## A second run

A second run does not create a second owner. When the data directory already
holds `aerie.db`, the store step becomes a note and the run continues with the
remaining steps. The run issues no enrolment token, because a token that nobody
spends is a token that expires in an hour:

```text
2. Store and owner
   you: /var/lib/aerie already holds a store; the owner and the master key stay as they are
```

## Tailscale

With Tailscale selected, the plan runs `tailscale serve --bg
http://127.0.0.1:8787` and the tailnet terminates TLS. The installer refuses to
continue when the node has no HTTPS certificate, no MagicDNS name, or an active
Funnel mapping. The login is a `you:` action: the installer will not log in to a
tailnet for the operator.

`--no-tailscale` keeps the hub on loopback and skips the check.

## What is not automated

- The group, the service user, and the service unit. The packages install the
  units; see [docs/operations/linux-packages.md](linux-packages.md).
- Unlocking and starting the hub. The plan tells the operator to run
  `aerie-hub serve`.
- The agent. `aerie-install` installs a hub; the agent enrols with
  `aerie-agent enrol --hub <url> --token-stdin`.
- The questions. Every answer is a flag. The guided walkthrough that reads a
  terminal lands with the terminal prompts, and the plan shape is ready for it.
