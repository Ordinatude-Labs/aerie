#!/bin/sh
# Builds the three Linux artefacts of the desktop application: a .deb, an .rpm,
# and an AppImage.
#
# Usage: installer/desktop/build.sh [--no-appimage]
#
#   --no-appimage  Build the .deb and the .rpm only. The AppImage needs a
#                  network fetch of appimagetool on the first run.
#
# The binaries are built by this script, from this tree, with
# `cargo build --release -p aerie-desktop`. It refuses when the build produced
# nothing, in the same way scripts/smoke.sh refuses: a package made from a
# `target/release` binary of unknown age is worse than no package at all. Use
# CARGO_TARGET_DIR to choose the target directory; the default is `target`, and
# it is never shared with another workspace.
#
# The script writes a SHA256SUMS over the artefacts it produced, so a consumer can
# check what they got even without a key. When AERIE_RELEASE_KEY names a `0600`
# key file, it also signs that checksum file with `aerie-install sign`, which
# writes SHA256SUMS.sig beside it — the same shape, and the same command, as the
# Linux release in scripts/release.sh. Without the key the packages are built and
# unsigned, and the script says so rather than leaving it to be guessed.
#
# Nothing is installed and no system package is downloaded; the one download is
# appimagetool, into the build directory.
#
# Everything is written under `dist/desktop`:
#
#   stage/             the tree all three artefacts are made from
#   aerie-desktop_<version>_<arch>.deb
#   aerie-desktop-<version>-1.<dist>.x86_64.rpm
#   aerie-desktop-<version>-x86_64.AppImage
#   SHA256SUMS         the checksum of every artefact above
#   SHA256SUMS.sig     the signature, when AERIE_RELEASE_KEY was set
#   AppDir/            the AppImage tree, runnable as AppDir/AppRun
set -eu

prog=build.sh
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

appimage=1
case "${1:-}" in
  --no-appimage) appimage=0 ;;
  -h|--help)
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  "") ;;
  *)
    echo "$prog: unknown argument: $1" >&2
    exit 2
    ;;
esac

step() {
  printf '%s: %s\n' "$prog" "$1" >&2
}

fail() {
  printf '%s: %s\n' "$prog" "$1" >&2
  exit 1
}

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ -z "$version" ]; then
  fail "cannot read the workspace version from Cargo.toml"
fi

for tool in cargo dpkg-deb rpmbuild objdump python3 ldd; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    fail "$tool is not installed; this script cannot build $tool's artefact"
  fi
done

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
target=$CARGO_TARGET_DIR
out=$root/dist/desktop
stage=$out/stage
mkdir -p "$out"

# ---------------------------------------------------------------- the binary

step "building aerie-desktop $version with cargo build --release"
cargo build --release -p aerie-desktop -p aerie-agent
agent=$target/release/aerie-agent
[ -x "$agent" ] || fail "missing local tool agent: $agent"
binary=$target/release/aerie-desktop
if [ ! -x "$binary" ]; then
  echo "$prog: the build did not produce $binary" >&2
  echo "$prog: refusing to package a binary that is not there" >&2
  exit 2
fi
step "binary: $(ls -l "$binary" | awk '{print $5 " bytes"}') $(sha256sum "$binary" | cut -c1-16)"

# ------------------------------------------------- what the binary needs

step "reading the shared libraries the binary needs"
link_report=$(ldd "$binary"; ldd "$agent")
printf '%s\n' "$link_report" | sed 's/^/    /' >&2

glibc_min=$(objdump -T "$binary" "$agent" 2>/dev/null |
  sed -n 's/.*GLIBC_\([0-9][0-9]*\.[0-9][0-9]*\).*/\1/p' |
  sort -uV | tail -1)
if [ -z "$glibc_min" ]; then
  fail "cannot read the minimum glibc version from $binary"
fi
step "the binary needs glibc >= $glibc_min (highest GLIBC_ symbol version it references)"

deb_depends=""
rpm_requires=""
add_deb_dep() {
  case ", $deb_depends," in
    *", $1,"*) ;;
    *) deb_depends="${deb_depends:+$deb_depends, }$1" ;;
  esac
}
add_rpm_requires() {
  case " $rpm_requires " in
    *" $1 "*) ;;
    *) rpm_requires="${rpm_requires:+$rpm_requires }$1" ;;
  esac
}

# Every soname ldd reports, and the package that carries it on each side. The
# table is the answer to "what does the binary need", so it stays next to the
# ldd call that produced it. `ldd` prints the whole closure, including the
# libraries that fontconfig needs, and every one of them is listed.
for soname in $(printf '%s\n' "$link_report" | awk '$2 == "=>" {print $1}' | sort -u); do
  case $soname in
    libc.so.6|libm.so.6|libpthread.so.0|libdl.so.2|librt.so.1)
      add_deb_dep "libc6 (>= $glibc_min)"
      add_rpm_requires "glibc >= $glibc_min"
      ;;
    libgcc_s.so.1)
      add_deb_dep "libgcc-s1"
      add_rpm_requires "libgcc"
      ;;
    libfontconfig.so.1)
      add_deb_dep "libfontconfig1"
      add_rpm_requires "fontconfig"
      ;;
    libfreetype.so.6)
      add_deb_dep "libfreetype6"
      add_rpm_requires "freetype"
      ;;
    libexpat.so.1)
      add_deb_dep "libexpat1"
      add_rpm_requires "expat"
      ;;
    libz.so.1)
      add_deb_dep "zlib1g"
      add_rpm_requires "zlib"
      ;;
    libbz2.so.1.0)
      add_deb_dep "libbz2-1.0"
      add_rpm_requires "bzip2-libs"
      ;;
    libpng16.so.16)
      add_deb_dep "libpng16-16"
      add_rpm_requires "libpng"
      ;;
    libbrotlidec.so.1|libbrotlicommon.so.1)
      add_deb_dep "libbrotli1"
      add_rpm_requires "brotli-libs"
      ;;
    # The platform credential store is reached over the session bus, and D-Bus
    # brings its own closure: systemd's libraries for the socket, and the
    # compression and crypto libraries those link. They are on every desktop, and
    # they are named here because the package must say what it needs rather than
    # hope (ADR 0033).
    libdbus-1.so.3)
      add_deb_dep "libdbus-1-3"
      add_rpm_requires "dbus-libs"
      ;;
    libsystemd.so.0)
      add_deb_dep "libsystemd0"
      add_rpm_requires "systemd-libs"
      ;;
    libcap.so.2)
      add_deb_dep "libcap2"
      add_rpm_requires "libcap"
      ;;
    libgcrypt.so.20)
      add_deb_dep "libgcrypt20"
      add_rpm_requires "libgcrypt"
      ;;
    liblz4.so.1)
      add_deb_dep "liblz4-1"
      add_rpm_requires "lz4-libs"
      ;;
    liblzma.so.5)
      add_deb_dep "liblzma5"
      add_rpm_requires "xz-libs"
      ;;
    libzstd.so.1)
      add_deb_dep "libzstd1"
      add_rpm_requires "libzstd"
      ;;
    libgpg-error.so.0)
      add_deb_dep "libgpg-error0"
      add_rpm_requires "libgpg-error"
      ;;
    *)
      # A guess here is how a package installs and then fails to start.
      fail "$soname has no package name in this script; add it to the mapping"
      ;;
  esac
done
if [ -z "$deb_depends" ]; then
  fail "the binary links no library this script knows; the ldd output above is the record"
fi
step "Debian depends: $deb_depends"
step "RPM requires: $rpm_requires"

# ------------------------------------------------------------- the stage

step "staging into dist/desktop/stage"
rm -rf "$stage"
install -d "$stage/usr/bin" \
  "$stage/usr/share/applications" \
  "$stage/usr/share/icons/hicolor/scalable/apps" \
  "$stage/usr/share/doc/aerie-desktop"
install -m 0755 "$binary" "$stage/usr/bin/aerie-desktop"
install -m 0755 "$agent" "$stage/usr/bin/aerie-desktop-agent"
install -m 0644 installer/desktop/aerie-desktop.desktop \
  "$stage/usr/share/applications/aerie-desktop.desktop"
install -m 0644 LICENSE "$stage/usr/share/doc/aerie-desktop/LICENSE"

# The icon is the window's own mark, not a second drawing of it: one SVG whose body is a token the
# window replaces per bot, and here is replaced once with the installation's blue and installed to
# the icon theme. A scalable icon means every launcher size is the real artwork rather than a bitmap
# that gets blurry at 48 pixels.
icon=$out/aerie-desktop.svg
# The mark is a square folded wing. It is still wrapped in a tile at build time rather than drawn
# twice: one artwork, one set of colours, and the tile and rounded corners are the wrapper's job.
# The script also resolves the three colour tokens, which are the same tones
# `crates/desktop/src/icon.rs` computes for a bot's helmet.
python3 installer/desktop/wrap-icon.py crates/desktop/ui/aerie.svg "$icon"
install -m 0644 "$icon" "$stage/usr/share/icons/hicolor/scalable/apps/aerie-desktop.svg"
step "icon: $icon, from crates/desktop/ui/aerie.svg, in a square tile"

# ------------------------------------------------------------- the .deb

step "building the Debian package"
arch=$(dpkg --print-architecture 2>/dev/null || echo amd64)
size=$(du -sk "$stage/usr" | cut -f1)
debdire=$out/deb
rm -rf "$debdire"
cp -a "$stage" "$debdire"
install -d "$debdire/DEBIAN"
sed -e "s/__VERSION__/$version/" \
  -e "s/__ARCH__/$arch/" \
  -e "s/__SIZE__/$size/" \
  -e "s|__DEPENDS__|$deb_depends|" \
  installer/desktop/debian/control.in >"$debdire/DEBIAN/control"
deb=$out/aerie-desktop_${version}_${arch}.deb
rm -f "$deb"
dpkg-deb --build --root-owner-group "$debdire" "$deb" >&2
step "wrote $deb"

# ------------------------------------------------------------- the .rpm

step "building the RPM"
rpmtop=$out/rpmbuild
rm -rf "$rpmtop"
install -d "$rpmtop"/BUILD "$rpmtop"/BUILDROOT "$rpmtop"/RPMS "$rpmtop"/SOURCES \
  "$rpmtop"/SPECS "$rpmtop"/SRPMS
spec=$out/aerie-desktop.spec
rpm_lines=$(printf '%s\n' "$rpm_requires" | sed 's/^/Requires:       /')
sed -e "s/__VERSION__/$version/" \
  -e "s/__DATE__/$(date '+%a %b %d %Y')/" \
  -e "s|__REQUIRES__|$rpm_lines|" \
  installer/desktop/rpm/aerie-desktop.spec.in >"$spec"
rpmbuild -bb \
  --define "_topdir $rpmtop" \
  --define "stage $stage" \
  --define "app_version $version" \
  "$spec" >&2
rpmfile=$(find "$rpmtop/RPMS" -name '*.rpm' -print -quit)
if [ -z "$rpmfile" ]; then
  fail "rpmbuild reported success and wrote no package"
fi
cp -f "$rpmfile" "$out/"
step "wrote $out/$(basename "$rpmfile")"

# ------------------------------------------------------------- the AppImage

if [ "$appimage" -eq 1 ]; then
  step "building the AppImage"
  appdir=$out/AppDir
  rm -rf "$appdir"
  cp -a "$stage/." "$appdir/"
  install -m 0755 installer/desktop/AppRun "$appdir/AppRun"
  install -m 0644 installer/desktop/aerie-desktop.desktop "$appdir/aerie-desktop.desktop"
  install -m 0644 installer/desktop/aerie-desktop.desktop "$appdir/usr/share/applications/aerie-desktop.desktop"
  install -m 0644 "$icon" "$appdir/aerie-desktop.svg"

  tool=$out/appimagetool-x86_64.AppImage
  url=https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  if [ ! -x "$tool" ]; then
    step "fetching appimagetool from $url"
    curl -fL --retry 2 -o "$tool" "$url" >&2
    chmod 0755 "$tool"
  fi
  step "appimagetool: $(sha256sum "$tool" | cut -d' ' -f1) (sha256)"
  ARCH=x86_64 "$tool" --version >&2 || true
  image=$out/aerie-desktop-${version}-x86_64.AppImage
  rm -f "$image"
  ARCH=x86_64 "$tool" "$appdir" "$image" >&2
  step "wrote $image"
else
  step "skipping the AppImage (--no-appimage)"
fi

# ------------------------------------------------------- checksums and signature

step "writing SHA256SUMS over the artefacts"
# The names are base names, which is what `aerie-install verify` looks up. The
# AppImage is named only when it was built, so the file never lists a file that
# is not there.
(
  cd "$out"
  set -- ./*.deb ./*.rpm
  if [ "$appimage" -eq 1 ]; then
    set -- "$@" ./*.AppImage
  fi
  for artefact in "$@"; do
    if [ ! -f "$artefact" ]; then
      fail "$artefact was named for the checksum file and is not there"
    fi
  done
  # Paths are stripped so the file names what a consumer downloads.
  sha256sum "$@" | sed 's|  \./|  |' >SHA256SUMS
)
step "wrote $out/SHA256SUMS"
sed 's/^/    /' "$out/SHA256SUMS" >&2

if [ -n "${AERIE_RELEASE_KEY:-}" ]; then
  if [ ! -f "$AERIE_RELEASE_KEY" ]; then
    fail "AERIE_RELEASE_KEY does not name a file: $AERIE_RELEASE_KEY"
  fi
  key_mode="$(ls -ld -- "$AERIE_RELEASE_KEY" | cut -c1-10)"
  if [ "$key_mode" != "-rw-------" ]; then
    fail "the release key must have mode 0600, and it has $key_mode"
  fi
  signer=$target/release/aerie-install
  if [ ! -x "$signer" ]; then
    fail "AERIE_RELEASE_KEY is set and $signer is not built; run cargo build --release -p aerie-installer"
  fi
  step "signing SHA256SUMS with $AERIE_RELEASE_KEY"
  "$signer" sign --sums "$out/SHA256SUMS" --key "$AERIE_RELEASE_KEY" >&2
  step "wrote $out/SHA256SUMS.sig"
else
  step "unsigned: set AERIE_RELEASE_KEY to sign SHA256SUMS (see scripts/release.sh)"
  rm -f "$out/SHA256SUMS.sig"
fi

step "artefacts in dist/desktop:"
ls -l "$out" | sed 's/^/    /' >&2
