#!/usr/bin/env bash
# Builds the Debian package, the RPM, and the plain archive in a container.
#
# Usage: [DOCKER="sudo -n docker"] installer/linux/build.sh [--no-cache]
#
# The results are unsigned. Sign them with `dpkg-sig` or `rpmsign` before a
# release; see docs/operations/linux-packages.md.
set -euo pipefail

cd "$(dirname "$0")/../.."

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "build.sh: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi

mkdir -p dist/linux

args=(--build-arg "APP_VERSION=${version}" --build-arg "FEDORA_IMAGE=${FEDORA_IMAGE:-fedora:latest}" --output type=local,dest=dist/linux)
if [[ "${1:-}" == "--no-cache" ]]; then
  args+=(--no-cache)
fi

# shellcheck disable=SC2086
${DOCKER:-docker} build -f installer/linux/Dockerfile "${args[@]}" .

if [[ "$(id -u)" -ne 0 ]] && [[ "${DOCKER:-docker}" == *sudo* ]]; then
  if [[ -n "$(find dist/linux ! -user "$(id -u)" -print -quit 2>/dev/null)" ]]; then
    ${DOCKER:-docker} run --rm -v "$PWD/dist:/dist" alpine:3 \
      sh -c "chown -R $(id -u):$(id -g) /dist" >/dev/null 2>&1 || true
  fi
fi

echo "artefacts in dist/linux:"
ls -l dist/linux
