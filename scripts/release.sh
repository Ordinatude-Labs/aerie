#!/bin/sh
# Build, checksum, and sign the Linux release artefacts on this host.
#
# This is the local form of .github/workflows/release.yml. It runs the same
# steps and writes the same files to dist/linux.
#
# Usage: scripts/release.sh [--version <version>] [--apply]
#
#   --version <version>  The version to release. Default: the workspace version
#                        in Cargo.toml. The two must match, because the package
#                        names come from Cargo.toml.
#   --apply              Run the commands. Without it the script prints each
#                        command and changes nothing.
#   --dry-run            Print each command and change nothing. This is the
#                        default.
#   -h, --help           Print this text and exit.
#
# AERIE_RELEASE_KEY must name the secret key file, and the file mode must be
# 0600. The script never prints the key. `aerie-install sign` reads the file and
# writes SHA256SUMS.sig next to the checksum file.
#
# The package build runs in a container. Set DOCKER when the host needs sudo:
#   DOCKER="sudo -n docker" scripts/release.sh --apply
set -eu

prog=release.sh
dry_run=1
version=""

usage() {
  cat <<'EOF'
Build, checksum, and sign the Linux release artefacts.

Usage: scripts/release.sh [--version <version>] [--apply]

  --version <version>  The version to release. Default: the Cargo.toml version.
  --apply              Run the commands. Without it nothing changes.
  --dry-run            Print each command and change nothing. This is the default.
  -h, --help           Print this text and exit.

AERIE_RELEASE_KEY must name the secret key file, with mode 0600.
The script prints every command that changes something before it runs it.

The package build uses a container. Set DOCKER when the host needs sudo:
  DOCKER="sudo -n docker" scripts/release.sh --apply
EOF
}

case "${1:-}" in
  -h|--help)
    usage
    exit 0
    ;;
esac

while [ "$#" -gt 0 ]; do
  case "$1" in
    --apply)
      dry_run=0
      ;;
    --dry-run)
      dry_run=1
      ;;
    --version)
      shift
      if [ "$#" -eq 0 ]; then
        echo "$prog: --version needs a value" >&2
        exit 2
      fi
      version="$1"
      ;;
    --version=*)
      version="${1#--version=}"
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "$prog: unknown argument: $1" >&2
      echo "  run: scripts/release.sh --help" >&2
      exit 2
      ;;
  esac
  shift
done

# Every command runs from the repository root, so a relative dist/ path and the
# relative paths in the other scripts agree.
cd "$(dirname "$0")/.."
root="$PWD"

# Print the command first, then run it unless this is a dry run. A command that
# fails stops the script, because a later step builds on an earlier one.
run() {
  printf '+'
  for argument in "$@"; do
    printf ' %s' "$argument"
  done
  printf '\n'
  if [ "$dry_run" -eq 1 ]; then
    return 0
  fi
  "$@"
}

declared="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [ -z "$declared" ]; then
  echo "$prog: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi
if [ -z "$version" ]; then
  version="$declared"
fi
# The artefact names come from Cargo.toml. A version that does not match them
# would label the wrong files.
if [ "$version" != "$declared" ]; then
  echo "$prog: version $version does not match the workspace version $declared" >&2
  exit 1
fi

# The secret key is checked before any step runs, in a dry run as well. A plan
# that cannot sign is not a plan for a release, and a key that another user can
# read is a key that is already lost.
if [ -z "${AERIE_RELEASE_KEY:-}" ]; then
  echo "$prog: AERIE_RELEASE_KEY is not set" >&2
  echo "  run: AERIE_RELEASE_KEY=\$HOME/aerie-release/aerie-release.key scripts/release.sh" >&2
  exit 1
fi
if [ ! -f "$AERIE_RELEASE_KEY" ]; then
  echo "$prog: AERIE_RELEASE_KEY does not name a file: $AERIE_RELEASE_KEY" >&2
  exit 1
fi
# `ls -l` gives the mode as the first ten characters. Only a plain file with
# mode 0600 passes. A symlink shows `l` and a wider mode, so it is refused too.
key_mode="$(ls -ld -- "$AERIE_RELEASE_KEY" | cut -c1-10)"
if [ "$key_mode" != "-rw-------" ]; then
  echo "$prog: the release key must have mode 0600, and it has $key_mode" >&2
  echo "  fix: chmod 0600 \"\$AERIE_RELEASE_KEY\"" >&2
  exit 1
fi

echo "== release $version =="
if [ "$dry_run" -eq 1 ]; then
  echo "dry run: the commands below are printed and not run"
fi

echo "== identity =="
run "$root/scripts/check-identity.sh"

echo "== build =="
run cargo build --workspace --release --locked

echo "== packages =="
# installer/linux/build.sh builds the .deb, the .rpm, and the .tar.gz in a
# container. It reads DOCKER from the environment and uses `docker` when it is
# unset. `aerie-install` comes from the build step above.
run "$root/installer/linux/build.sh"

echo "== desktop packages =="
# The desktop application is packaged from the same tree and signed with the same
# key. Its build writes SHA256SUMS itself and signs it when AERIE_RELEASE_KEY is
# set, which is why the key is passed through here rather than read again later.
run env AERIE_RELEASE_KEY="$AERIE_RELEASE_KEY" "$root/installer/desktop/build.sh"

echo "== sbom =="
# The bill of materials is written from Cargo.lock, which the build used with
# --locked, so the documents describe the versions that are in the artefacts and
# not the versions that a later resolve would pick. One per tree, so the checksum
# step covers each and a consumer can verify it like any other file.
run python3 "$root/scripts/sbom.py" --out dist/linux/aerie-$version.sbom.cdx.json
run python3 "$root/scripts/sbom.py" --out dist/desktop/aerie-desktop-$version.sbom.cdx.json

echo "== checksums =="
# The checksum file is written inside its tree so that it names the artefacts by
# base name, which is what `aerie-install verify` looks up. The desktop build
# wrote its own file over the packages; this rewrites it so the SBOM is covered
# by the signature too.
run sh -c 'cd dist/linux && sha256sum ./*.deb ./*.rpm ./*.tar.gz ./*.sbom.cdx.json > SHA256SUMS'
run sh -c 'cd dist/desktop && for f in ./*.deb ./*.rpm ./*.AppImage ./*.sbom.cdx.json; do [ -f "$f" ] && printf "%s  %s\n" "$(sha256sum "$f" | cut -d" " -f1)" "${f#./}"; done > SHA256SUMS'

echo "== signature =="
run "$root/target/release/aerie-install" sign --sums dist/linux/SHA256SUMS \
  --key "$AERIE_RELEASE_KEY"
run "$root/target/release/aerie-install" sign --sums dist/desktop/SHA256SUMS \
  --key "$AERIE_RELEASE_KEY"

if [ "$dry_run" -eq 1 ]; then
  echo "dry run: nothing was built, written, or signed"
  exit 0
fi

echo "artefacts in dist/linux:"
ls -l dist/linux
echo "artefacts in dist/desktop:"
ls -l dist/desktop
