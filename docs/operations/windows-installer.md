# Windows installer

Status: partial. The installer builds and installs the binaries. The Windows
agent is a shell: it starts and copies files, and it refuses every job until the
job path is ported, because egress isolation is Linux-only today.

Parent: [docs/README.md](../README.md).
Design source: [Phase 2](../plan/implementation-plan.md#phase-2-guided-installer-tailscale-onboarding-and-hardened-mode), [Phase 10](../plan/implementation-plan.md#phase-10-mcp-desktop-app-packaging-and-signed-releases).

## What the installer does

- Installs `aerie-hub.exe`, `aerie-agent.exe`, and `aerie-install.exe` into
  `C:\Program Files\Aerie`.
- Creates `C:\ProgramData\Aerie` and `C:\ProgramData\Aerie\logs`, with an ACL that
  grants only Administrators and SYSTEM. `ProgramData` inherits an entry that lets
  every local user read, and a database plus a sealed key ring is not something a
  local user should read.
- Optionally adds the directory to the system `PATH`.
- Optionally registers `AerieAgent` as a Windows service. The task is unchecked,
  because the agent needs enrolment before it has anywhere to connect.
- Opens a console with `aerie-install --dry-run`, so the operator reads the plan
  before anything runs.

What it does not do: it does not enrol the machine, does not write a secret, and
does not remove the data directory on uninstall. A secret in an installer log is
a leaked secret, and the data directory holds the only copy of the database.

## Build it

Two ways, both from Linux. No Windows host and no MSVC licence are needed.

```bash
# Directly, with Docker BuildKit
installer/windows/build.sh

# When the user is not in the docker group
DOCKER="sudo -n docker" installer/windows/build.sh
```

The script writes `dist/windows/aerie-<version>-setup.exe`. The container does
two things:

1. `rust:1-bookworm` with `gcc-mingw-w64-x86-64` cross-compiles the three
   binaries for `x86_64-pc-windows-gnu`.
2. `amake/innosetup` runs Inno Setup under Wine and compiles
   [`installer/windows/aerie.iss`](../../installer/windows/aerie.iss).

The last stage holds only the setup executable, so `docker build --output`
writes one file and no layers. A release pins the Inno Setup image by digest
through `INNOSETUP_IMAGE`; the registry publishes no numbered tags, so a digest
is the only reproducible pin:

```bash
INNOSETUP_IMAGE="amake/innosetup@sha256:<digest>" installer/windows/build.sh
```

Record the Inno Setup version and the digest in the release notes. Ordinary
builds use `latest`; a wrong digest fails the build with no useful message, so
the pinned digest is recorded before the release. Read one with `docker pull
amake/innosetup:latest && docker inspect --format '{{index .RepoDigests 0}}'
amake/innosetup:latest`.

## Build it with Dokploy

Dokploy runs services. A build job is not a service, so treat it as a one-shot:

The hosted instance is <https://dokploy-admin.ordinatude.dev/>. No credential
lives in this repository, and none should.

1. Create a Compose service in the Ordinatude-Labs project from
   [`installer/windows/compose.dokploy.yml`](../../installer/windows/compose.dokploy.yml).
2. Deploy it once. The build writes the setup executable into the `aerie-dist`
   volume.
3. Open a terminal on the container and copy the file out, or mount the volume
   on a helper container.

Set `APP_VERSION` in the Dokploy environment, or the file name will not match the
build. The Compose file falls back to `0.0.0`, which is the workspace version at
the time of writing, and a stale fallback is worse than a failed build.

This is a compromise, not a design. Dokploy is a deployment platform, and an
artefact that a release needs should come from a build that records what it
built. Phase 10 adds signed releases with SBOM and provenance; that is where the
Windows artefact belongs.

## Sign the artefact

The build is unsigned, and the release gate refuses an unsigned installer.

```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 `
  /f certificate.pfx /p <password> dist\windows\aerie-0.0.0-setup.exe
```

Inno Setup can also sign during the build: pass
`/Ssigntool="signtool sign /fd SHA256 ... $f"` to `iscc` and add
`SignTool=signtool` to `[Setup]`. The container has no certificate, so the
release step does it on a host that does.

## Test it

The container writes the artefact, not a working install. A test needs a Windows
host or a Wine prefix with Inno Setup available:

```bash
# Inside the packaging image, with the artefact mounted
wine dist/windows/aerie-0.0.0-setup.exe /SILENT /LOG=C:\\setup.log
```

Then check `C:\Program Files\Aerie` holds three binaries, `C:\ProgramData\Aerie`
holds no inherited `Users` entry, and `sc query AerieAgent` reports the service
when the task was selected.

## Open items

- The agent has no Windows service wrapper, so `sc create` starts a process that
  exits. The service task is honest about the prerequisite but not about the
  wrapper.
- `aerie-agent` refuses every job on Windows, because the egress probe cannot
  isolate a namespace there. Phase 10 ports the job path.
- The installer is unsigned and unpinned.
- There is no upgrade test and no rollback test.
