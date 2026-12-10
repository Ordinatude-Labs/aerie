# Linux packages

Status: partial. The Debian package, the RPM, and the plain archive build and
were inspected. Nothing is signed yet, and no package is installed by an
automated test.

Parent: [docs/README.md](../README.md).
Design source: [Phase 2](../plan/implementation-plan.md#phase-2-guided-installer-tailscale-onboarding-and-hardened-mode).

## What the packages install

| Path | What |
|---|---|
| `/usr/bin/aerie-hub`, `/usr/bin/aerie-agent`, `/usr/bin/aerie-install` | The three binaries. |
| `/usr/lib/systemd/system/aerie-hub.service` | The hub on `127.0.0.1:8787`, as the `aerie` user, with a hardening profile. |
| `/usr/lib/systemd/system/aerie-agent.service` | The agent, which starts only when `/etc/aerie/agent.json` exists. |
| `/var/lib/aerie`, `/var/lib/aerie-agent` | State, mode `0700`, owned by `aerie`. |
| `/etc/aerie` | Configuration, mode `0750`, `root:aerie`. |

The packages **enable** the hub unit and do not start it. The hub needs
`store init` first and the agent needs enrolment, so starting them at install
time produces two failed units and hides the real first step.

The data directory is never removed, not even by `purge`. It holds the database
and the sealed keys, and it is the only copy.

## Build them

```bash
installer/linux/build.sh
DOCKER="sudo -n docker" installer/linux/build.sh   # when not in the docker group
```

The container has three stages: a `rust:1-bookworm` build, a
`debian:bookworm-slim` package stage, and a `fedora` RPM stage. The last stage
holds only the artefacts, so `docker build --output` writes three files:

| Artefact | Inspect it with |
|---|---|
| `aerie_<version>_amd64.deb` | `dpkg-deb -I`, `dpkg-deb -c` |
| `aerie-<version>-1.<dist>.x86_64.rpm` | `rpm -qip`, `rpm -qlp`, `rpm -qp --scripts` |
| `aerie-<version>-linux-x86_64.tar.gz` | `tar -tzf`, then `./install.sh --dry-run` |

The RPM release tag is `%{?dist}`, so the file name depends on the Fedora base
image. A release pins it by digest through `FEDORA_IMAGE`, which keeps the
artifact name reproducible:

```bash
FEDORA_IMAGE="fedora:42@sha256:<digest>" installer/linux/build.sh
```

Record the Fedora release and the digest in the release notes. Ordinary builds
use `fedora:latest` so the next Fedora update is picked up without an edit. To
read a digest: `docker pull fedora:42 && docker inspect --format
'{{index .RepoDigests 0}}' fedora:42`.

## The shell installer

The archive holds the same binaries, the units, an `install.sh`, and a
`SHA256SUMS`. It is for a host without a package manager, or for an install under
`/opt`:

```bash
tar -xzf aerie-<version>-linux-x86_64.tar.gz
cd aerie-<version>-linux-x86_64
sha256sum -c SHA256SUMS
sudo ./install.sh --dry-run    # prints every command and changes nothing
sudo ./install.sh
```

`install.sh` refuses to continue when a checksum does not match, when the archive
does not match the architecture, or when `sha256sum` is missing. `--prefix`
moves the binaries, `--no-service` skips systemd, `--yes` skips the prompt.

## Sign them

Nothing here is signed, and the release gate refuses an unsigned artefact.

```bash
dpkg-sig --sign builder aerie_<version>_amd64.deb
rpmsign --addsign --key-id <id> aerie-<version>-1.<dist>.x86_64.rpm
gpg --detach-sign --armor dist/linux/aerie-<version>-linux-x86_64.tar.gz
```

An RPM that is signed but whose key the host does not trust is not installable
with `dnf` unless the key is imported, and that is the correct behaviour.

## Open items

- No signature, and no key distribution.
- No automated install test: a container can install the `.deb` and run
  `aerie-hub --version`, and that test does not exist yet.
- No upgrade or rollback test.
- The `aarch64` build is not produced. Cross-compiling `aarch64` needs a sysroot
  or an emulated build, and neither is set up.
- FreeBSD is not packaged.

## macOS

See [macos-package.md](macos-package.md): a `.pkg`, not a `.dmg`.
