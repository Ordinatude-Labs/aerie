# Install

Status: implemented for the hub on Linux, with a terminal walkthrough.

The installer inspects the host, turns the answers into a plan, prints the plan,
and then runs it. It creates the data directory, the owner, the master key, the
recovery key, and the first enrolment token. It refuses to start on a host that
fails a check.

Parent: [docs/README.md](../README.md).

## The first run, after the install

A hub with no owner serves nothing, so it prints one thing at startup:

```
This hub has no owner. Open http://127.0.0.1:8080/setup and paste this token:

  9f2c…

It works once, for 300 seconds.
```

The page at `/setup` takes the owner account, its password, and the model endpoint — the provider
name, its kind, the base URL, the models, and the key. The key is sealed with the hub's master key
before it is stored, and the provider it writes is what the hub answers with after a restart
([ADR 0022](../decisions/0022-first-run-setup.md)).

The token is the whole of the protection, and it is enough only because it exists once: the page
works before the hub has an account, so anybody who can reach the port can reach the page, and
whoever can reach it and read the hub's terminal is the person who may set it up. Five minutes and
one use bound that to the person who started the process. A hub that already has an owner prints
none, and the route refuses with `403` whatever is presented.

The command line still works and is unchanged: `aerie-hub store init --owner … --password-stdin`,
then `AERIE_BASE_URL` and a key on standard input. The wizard writes the same two things.

## Design source

- [7.9 Guided installer and Tailscale onboarding](../plan/implementation-plan.md#79-guided-installer-and-tailscale-onboarding)
- [10. Desktop and deployment](../plan/implementation-plan.md#10-desktop-and-deployment)

## Verify a download first

```sh
curl -fsSLO https://example.invalid/aerie/aerie_0.0.0_amd64.deb
curl -fsSLO https://example.invalid/aerie/SHA256SUMS
aerie-install verify aerie_0.0.0_amd64.deb
```

The command prints the digest on a match and exits 0. On a mismatch it prints
both digests and exits 1, and it exits 1 when the file is not named in the
checksum file at all, because a file without an entry cannot be verified.

Add the signature and the key when the release publishes them:

```sh
aerie-install verify aerie_0.0.0_amd64.deb \
  --signature SHA256SUMS.sig \
  --public-key aerie-release.pub
```

The signature is checked **before** the hash. A checksum file that nobody signed
can be replaced together with the artefact it describes, so the hash it carries
means nothing until the signature over the file verifies.

| File | Format |
| --- | --- |
| `SHA256SUMS` | The `sha256sum` form, one `<hex>  <name>` per line. |
| `SHA256SUMS.sig` | Ed25519 over the exact bytes of `SHA256SUMS`, lowercase hex, 128 characters. |
| `aerie-release.pub` | The 32-byte Ed25519 public key in lowercase hex. `#` comments are allowed. |

This is the Aerie release signature and not minisign or cosign. A key that
arrives over the same connection as the artefact proves nothing, so the key must
reach the operator by a channel they already trust, such as the release notes of
a version they installed before.

Without `--signature` the command checks the download only, and it says so.

## Sign a release

The maintainer, on the release host, not on a hub:

```sh
aerie-install keygen --out ~/aerie-release
sha256sum dist/linux/*.deb dist/linux/*.rpm > dist/SHA256SUMS
aerie-install sign --sums dist/SHA256SUMS --key ~/aerie-release/aerie-release.key
```

`keygen` writes `aerie-release.key` with mode `0600` and `aerie-release.pub`,
and it refuses to replace either file. `sign` writes `SHA256SUMS.sig` next to the
checksum file. Move the secret key offline after the first use: anyone who has it
can sign a release, and a key held only in a memory of a build host is a key that
is one compromise away from being someone else's.

The public key ships in the release notes. It is the one file that must reach the
operator by a channel they trust, and it is the reason the signature means more
than the hash.

## The walkthrough

Typed at a terminal, the installer asks four questions and takes the value in
brackets when the operator presses Enter:

```text
Aerie hub installation. Press Enter to keep the value in brackets.
Data directory [/var/lib/aerie]:
Loopback port [8787]:
Publish over Tailscale on this host? Answer no to stay on loopback [Y/n]:
Owner name [owner]:
```

Then it prints the plan, asks `Apply this plan to this host?`, and asks for the
owner password with the echo off. The password is written to the standard input
of `aerie-hub store init`, so it never appears in the terminal, in the
scrollback, or in `argv`.

A host with no controlling terminal never prompts. The questions read
`/dev/tty`, not the standard input, so a script that pipes a file into the
installer cannot answer a question by accident.

`--interactive` asks even when the answers are on the command line.
`--non-interactive` asks nothing: every answer comes from a flag or a default.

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
| `--interactive` | Ask, even when a flag set the answer. |
| `--non-interactive` | Ask nothing. A service and a test use this. |

The password never travels on a command line. It arrives on the standard input
of `aerie-hub store init` through a pipe, from `--password-file`, from the
installer's own standard input, or from a walkthrough prompt that turns the echo
off. A password file that another user can read is refused with its mode in the
message.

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

## Install an agent

```sh
aerie-install agent --hub-url wss://hub.example.ts.net --token-file /root/enrol.token \
  --data-dir /var/lib/aerie --allowed-root /srv/project --mode hardened
```

The plan creates the data directory at `0700`, writes `agent.json` at `0600`,
runs the enrolment with the token on standard input, and finishes with
`aerie-agent doctor`. The token is asked for with the echo off, read from a
`0600` file, or piped; it never appears in an argument or in a log. An existing
`agent.json` is refused unless `--repair` is given.

## Release signing

`scripts/release.sh` builds, writes `SHA256SUMS`, and signs it with
`AERIE_RELEASE_KEY`, refusing a key file that another user can read and printing
every command before it runs. `.github/workflows/release.yml` is the same steps
on demand: it is `workflow_dispatch` only, a dry run cannot reach the publish
job, and the key is written from a secret into a `0600` file that an exit trap
deletes.

## Repair and uninstall

`aerie-install --repair` keeps the store and the keys and re-runs only what can
drift: the data directory mode, `aerie-hub doctor`, and the service units. It
refuses when the store is missing, and it issues no token.

`aerie-install --uninstall` stops the units and prints every removal. The units
and the binaries go only with `--purge`, and the data directory goes only with
`--purge-data`, because the master key lives there and a delete is not a
reinstall.

## Agent modes

The installer sets up a hub and not an agent. When you write the agent config by
hand, choose the mode deliberately:

```json
{
  "mode": "hardened",
  "hub_url": "wss://hub.example.ts.net",
  "data_dir": "/var/lib/aerie",
  "egress": "netns",
  "allowed_roots": ["/srv/project"],
  "persist": { "paths": ["/home/owner/.ssh/authorized_keys"] }
}
```

`hardened` refuses a job network, a missing data directory, no roots, `/`,
`/root`, `/home`, and root. The refusal names the setting, so the agent does not
start on a config that contradicts the choice. See
[docs/components/agent.md](../components/agent.md).

`persist.paths` is optional and empty by default. A path listed there is one the
agent keeps a private copy of and puts back when it changes: a watch runs every
`persist.interval_secs` (default 5) while the agent serves, and a check also runs
after every job and on demand. Set `"interval_secs": 0` to keep the check after a
job and drop the watch. Run `aerie-agent persist baseline` after the first start,
or the list protects nothing. A change made by hand is reverted unless the owner
approves it from the hub with `aerie-hub persist approve --machine <id> --path
<path>`, which is bound to the content the agent reported. See
[docs/security/persistence-guard.md](../security/persistence-guard.md) for the
latency it does not hide.

### Rolling an approved change back

An approval replaces the baseline, so the agent keeps the copy it replaced:

| What | Where |
| --- | --- |
| The kept copies | `<data-dir>/persist-history/<sha256>`, mode `0600`, one file per version |
| The list, with the approval that replaced each | `<data-dir>/persist-history.json`, mode `0600` |
| How many are kept per path | `persist.history_keep`, default 10, floor 1 |

The copies never leave the machine. The hub is told each version's hash, when it
was replaced, and which approval replaced it, and nothing else — the same rule
as the diff ([ADR 0035](../decisions/0035-the-content-of-a-protected-file-is-read-where-the-file-is.md)),
in the other direction.

`persist.history_keep` is the retention rule and the only place it is set. When a
path holds more versions than the limit, the oldest are dropped and their copies
deleted. The newest previous copy — the one a rollback restores — is never
dropped, however low the limit goes: lowering it to `0` still keeps one. Nobody
on the hub can lower it, because the hub holds no copy and no authority over the
machine's files.

```sh
# what this machine is holding, newest first
aerie-agent persist history /home/owner/.ssh/authorized_keys

# what the hub heard, for every machine or one path
aerie-hub persist versions --machine <id> [--path <path>]

# put a version back, with a reason
aerie-hub persist rollback --machine <id> --path /home/owner/.ssh/authorized_keys \
  --version <sha256> --reason "the key was added by mistake"
```

A rollback issues the same signed single-use grant an approval does, bound to the
path and to the hash of the version being restored; the agent verifies it with
the key it pinned, re-hashes its kept copy before writing it, and records
`persist.rolled_back`. The hub records `persist.rollback_issued` with the reason,
and the approval identifier joins the two rows. A rollback to a version the hub
never heard of is refused before a grant exists, and so is a kept copy whose
bytes no longer hash to the version it is filed under. The baseline a rollback
replaces is kept in turn, so a rollback can be rolled back.

The Security panel lists each kept version and the exact command; it does not
have a rollback button. A click would have to mint the grant, and a window is the
easiest thing in this system to leave open, so the one click is the command above
([ADR 0018](../decisions/0018-persistence-approval-by-hash.md), plan §7.49.293).

## What is not automated

- The group, the service user, and the service unit. The packages install the
  units; see [docs/operations/linux-packages.md](linux-packages.md).
- Unlocking and starting the hub. The plan tells the operator to run
  `aerie-hub serve`.
- The agent. `aerie-install` installs a hub; the agent enrols with
  `aerie-agent enrol --hub <url> --token-stdin`.
- The agent. There is no agent walkthrough, and no repair or uninstall path.

## Acceptance on a second machine

The gate in `scripts/check.sh` proves Linux, and the rest of this page assumes it. A machine
that is not the build host runs the smaller check:

```
bash scripts/acceptance.sh
```

It prints the platform it ran on, then one line per check: the toolchain versions, the
workspace build, the suite, the two binaries' help, and — on Linux — `setpriv` and the X11
backend. Everything it expects to fail on a platform is named in the script, so a known
failure is not mistaken for a new one. It exits non-zero only on a check that is not
expected to fail.

What it does not do is the smoke run: that needs `setpriv`, `xvfb-run`, and a Linux job
sandbox, and on Windows it needs WSL. A platform without those gets the build and the
doctor, which is what "the binary starts and reports itself" means.

FreeBSD is the one exception. The script refuses the platform before the build and names
the reason; FreeBSD is not a supported platform in this version
([ADR 0027](../decisions/0027-freebsd-is-not-a-supported-platform.md)).

