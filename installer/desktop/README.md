# The Aerie desktop packages

These are the Linux artefacts of **`aerie-desktop`**, the native application from
[ADR 0030](../decisions/0030-native-desktop-app.md). They are not the hub and
agent packages in [`installer/linux/`](../linux/). That tree installs three
command line tools and two systemd units; this tree installs one window.

The application starts its own hub on `127.0.0.1` in the same process. There is
therefore **no service unit, and its absence is deliberate**. A unit would give a
second hub a second data directory, and the person would have to start it.

## What each artefact contains

All three hold the same five files, built from one staged tree in
`dist/desktop/stage`:

| Path | What |
|---|---|
| `/usr/bin/aerie-desktop` | The binary, from `cargo build --release -p aerie-desktop`. |
| `/usr/bin/aerie-desktop-agent` | Local tool worker supervised by the desktop app. |
| `/usr/share/applications/aerie-desktop.desktop` | The menu entry. It runs `aerie-desktop` and names the icon. |
| `/usr/share/icons/hicolor/scalable/apps/aerie-desktop.svg` | The icon, scalable, from the window's own mark. |
| `/usr/share/doc/aerie-desktop/LICENSE` | The Apache-2.0 text. |

| Artefact | Name | Package system |
|---|---|---|
| Debian package | `aerie-desktop_<version>_amd64.deb` | `dpkg`, `apt` |
| RPM package | `aerie-desktop-<version>-1.x86_64.rpm` | `rpm`, `dnf` |
| AppImage | `aerie-desktop-<version>-x86_64.AppImage` | None. It is one file. |

The version comes from `[workspace.package] version` in `Cargo.toml`, so all
three agree with the binary and with each other. The maintainer line is the one
`installer/linux/debian/control` uses.

## Automatic job containers

The packaged `aerie-desktop-agent` uses a digest-pinned Alpine image for shell and file
jobs when the configuration omits `containers`. Podman or Docker starts the container
on demand, reusing its local cache or pulling the pinned image on first use. Install
a working runtime first. The base image provides a shell and basic file utilities.
Projects needing Git or compilers require an appropriate approved development image.

An explicit container configuration takes precedence, including an empty block.
This default does not enable a graphical desktop, host execution or extra folder
access. The standalone `aerie-agent` keeps its original opt-in behavior.

Choose **Share folder** to give local bots read and write access to one project.
New job containers mount that folder at its original absolute path alongside the
bot workspace. The bot can use `run` with that path. Workspace file tools still
use relative paths. Stop sharing or quit to remove the mount from future jobs.
A running container keeps its mount until it exits.

## Install

```bash
sudo apt install ./aerie-desktop_<version>_amd64.deb
sudo dnf install ./aerie-desktop-<version>-1.x86_64.rpm
chmod +x aerie-desktop-<version>-x86_64.AppImage && ./aerie-desktop-<version>-x86_64.AppImage
```

The AppImage needs no install and no root. Run it from any directory; it mounts
itself, starts the binary, and unmounts on exit. If FUSE is not available, run it
with `--appimage-extract-and-run`.

None of the three creates a user, a group, a directory under `/var/lib`, or a
unit file. The application creates its own data directory on first run, in the
user's own home.

## What the application needs at run time

The dependencies were read from `ldd` of the binary that was packaged, not
guessed. On this host that is:

```
libfontconfig.so.1  libfreetype.so.6  libexpat.so.1  libz.so.1
libbz2.so.1.0       libpng16.so.16    libbrotlidec.so.1
libbrotlicommon.so.1 libgcc_s.so.1    libm.so.6      libc.so.6
```

`libc` is the highest demand: the binary references `GLIBC_2.39` symbols, so the
package requires `libc6 (>= 2.39)` on Debian and `glibc >= 2.39` on RPM. The
`installer/desktop/build.sh` script reads that number from `objdump -T` and fails
when it meets a soname it has no package name for.

The platform credential store is reached over the session bus, which is why
`libdbus-1` and the closure it brings (`libsystemd`, `libcap`, `libgcrypt`,
`liblz4`, `liblzma`, `libzstd`, `libgpg-error`) are in the list above and in the
package dependencies (ADR 0033). They are present on any desktop that has a
session bus at all; a host without one still runs, with the master key in a
`0600` file.

Two more things are needed and neither is a library:

- **An X11 or Wayland display.** The window comes from `winit` and the software
  renderer, so there is no GL, EGL, GTK, or WebKit dependency.
- **Fonts.** `fontconfig` finds them. A host with fontconfig and no font draws a
  window with no text.

The AppImage bundles no library on purpose. glibc must not be bundled, and the
other libraries are the host's, exactly as the packages declare them.

## Build

```bash
export CARGO_TARGET_DIR=$PWD/target
export CARGO_BUILD_JOBS=4
installer/desktop/build.sh                 # all three
installer/desktop/build.sh --no-appimage   # the .deb and the .rpm only
```

The script builds the binary first. It refuses to package when
`target/release/aerie-desktop` is missing after the build, in the same way
`scripts/smoke.sh` refuses. Everything lands in `dist/desktop`.

Build one artefact from the staged tree:

```bash
# the .deb
dpkg-deb --build --root-owner-group dist/desktop/deb dist/desktop/aerie-desktop_0.0.0_amd64.deb

# the .rpm
rpmbuild -bb --define "_topdir $PWD/dist/desktop/rpmbuild" \
  --define "stage $PWD/dist/desktop/stage" \
  --define "app_version 0.0.0" dist/desktop/aerie-desktop.spec

# the AppImage
ARCH=x86_64 dist/desktop/appimagetool-x86_64.AppImage \
  dist/desktop/AppDir dist/desktop/aerie-desktop-0.0.0-x86_64.AppImage
```

`installer/desktop/build.sh` writes `dist/desktop/deb/DEBIAN/control` and
`dist/desktop/aerie-desktop.spec` from the `*.in` files in this directory, so
both carry the version, the architecture, and the dependencies it just measured.

### The AppImage tool

`appimagetool` is not installed on this host. The script downloads the official
continuous release into the build directory on the first run:

```
https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
```

It then records the SHA-256 of what it fetched and runs `--version` before it
packages anything. The file lives in `dist/desktop`, so a second run uses the
copy it already has and no network is touched. The tool downloads its own
runtime from `https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64`.

## Check an artefact

```bash
dpkg-deb -I dist/desktop/aerie-desktop_0.0.0_amd64.deb
dpkg-deb -c dist/desktop/aerie-desktop_0.0.0_amd64.deb
rpm -qip dist/desktop/aerie-desktop-0.0.0-1.x86_64.rpm
rpm -qlp dist/desktop/aerie-desktop-0.0.0-1.x86_64.rpm
rpm -qpR dist/desktop/aerie-desktop-0.0.0-1.x86_64.rpm
```

The window is the property, so the check starts the application and looks for
it:

```bash
DISPLAY=:0 installer/desktop/smoke.sh dist/desktop/aerie-desktop-0.0.0-x86_64.AppImage
DISPLAY=:0 installer/desktop/smoke.sh dist/desktop/AppDir/AppRun
```

The script waits up to 30 seconds for a **new** window titled `Aerie` whose
`_NET_WM_PID` is the process it started, prints the line `xwininfo` gave, and
stops the process. A window that was already on the display cannot pass the
check, because it belongs to another process.

To check the package rather than the build tree, unpack it and run the binary
from the unpacked tree. `dpkg-deb -x` and `rpm2cpio | cpio -idm` are enough, and
neither needs root.

## The icon

The icon is the window's own mark, from `crates/desktop/ui/aerie.svg`: a folded wing whose three
colour tokens the window resolves to the installation's blue. The bots draw a separate Exanimus helmet
from `crates/desktop/ui/bot.svg` with the same tokens in each bot's colour. One source per drawing, so
the launcher and the window cannot disagree.

The wing is square. `build.sh` wraps it in a tile on the panel colour with
`installer/desktop/wrap-icon.py`, which also resolves the three tokens to the installation's blue. The
result is installed to `hicolor/scalable/apps`, so every size a launcher asks for is the real artwork
rather than a bitmap that blurs at 48 pixels. Both files are written into `dist/desktop` on every run,
so they are build outputs and never blobs of unknown origin. To produce the icon by hand:

```bash
python3 installer/desktop/wrap-icon.py \
  crates/desktop/ui/aerie.svg dist/desktop/aerie-desktop.svg
```

The three tones it resolves are the ones `crates/desktop/src/icon.rs` computes — that file has a test
asserting the exact values, so the two cannot drift apart silently. The script is Python standard
library only, like the rest of the installer: no librsvg, no cairosvg, no system library.

## Checksums and the signature

The build writes `dist/desktop/SHA256SUMS` over every artefact it produced, so a
consumer can check what they downloaded even without a key. When
`AERIE_RELEASE_KEY` names a `0600` key file it also signs that file, and the
result is `SHA256SUMS.sig` beside it:

```bash
AERIE_RELEASE_KEY=$HOME/aerie-release/aerie-release.key \
  installer/desktop/build.sh

cd dist/desktop
aerie-install verify aerie-desktop_<version>_amd64.deb \
  --sums SHA256SUMS --signature SHA256SUMS.sig \
  --public-key $HOME/aerie-release/aerie-release.pub
```

`verify` checks the signature first and the hash second, and says which it did.
A file whose hash does not match, or that is not named in the file, is refused
rather than installed. `scripts/release.sh` runs the same steps for both trees,
and it also writes `aerie-desktop-<version>.sbom.cdx.json` here, so the signature
covers the bill of materials too.

## What is not done

- **The packages carry no package-manager signature.** `dpkg-sig` and `rpmsign`
  want a GPG key, and this release key is an Ed25519 file key. What is signed is
  the checksum file, which is the same shape the Linux release uses: a consumer
  verifies `SHA256SUMS.sig`, then the hash of the artefact. A GPG signature inside
  a `.deb` or an `.rpm` is a separate decision.
- **No installed-artefact test** (see below).
- **No AppStream metadata.** `appimagetool` warns that
  `usr/share/metainfo/aerie-desktop.appdata.xml` is missing. It is a warning, not
  an error, and the file does not exist yet.
- **No installed-artefact test.** The packages were built and inspected, and the
  binary inside each was run from the unpacked tree. No automated test installs
  one, so `apt install` and `dnf install` depend on the declarations above being
  right.
- **The RPM requirements were not resolved by `dnf` on this host.** The names
  come from the mapping in `build.sh` and were read back with `rpm -qpR`.

## Window zoom

Hold Alt and scroll up or down to change the size of text and controls together.
Ctrl++ and Ctrl+= zoom in, Ctrl+- zooms out and Ctrl+0 resets to the display's
default scale. Aerie remembers the zoom level between launches, from 70% to 200%.
