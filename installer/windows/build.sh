#!/usr/bin/env bash
# Builds the Windows installer in a container and writes it to dist/windows.
#
# Usage: [DOCKER="sudo -n docker"] installer/windows/build.sh [--no-cache]
#
# DOCKER names the docker command. Use it when the user is not in the docker
# group, for example DOCKER="sudo -n docker".
#
# The result is unsigned. A release needs a signing step; see
# docs/operations/windows-installer.md.
set -euo pipefail

cd "$(dirname "$0")/../.."

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "build.sh: cannot read the workspace version from Cargo.toml" >&2
  exit 1
fi

mkdir -p dist/windows

args=(--build-arg "APP_VERSION=${version}" --build-arg "INNOSETUP_IMAGE=${INNOSETUP_IMAGE:-amake/innosetup:latest}" --output type=local,dest=dist/windows)
if [[ "${1:-}" == "--no-cache" ]]; then
  args+=(--no-cache)
fi

# shellcheck disable=SC2086
${DOCKER:-docker} build -f installer/windows/Dockerfile "${args[@]}" .

# A build under sudo writes root-owned files. Hand them back to the caller.
if [[ "$(id -u)" -ne 0 ]] && [[ -n "${SUDO_USER:-}" || "${DOCKER:-docker}" == *sudo* ]]; then
  if [[ -n "$(find dist/windows ! -user "$(id -u)" -print -quit 2>/dev/null)" ]]; then
    ${DOCKER:-docker} run --rm -v "$PWD/dist:/dist" alpine:3 sh -c "chown -R $(id -u):$(id -g) /dist" >/dev/null 2>&1 || true
  fi
fi

setup="$(ls -1 dist/windows/aerie-*-setup.exe 2>/dev/null | head -1 || true)"
if [[ -z "$setup" ]]; then
  echo "build.sh: the build produced no setup executable" >&2
  exit 1
fi

echo "wrote ${setup} ($(stat -c '%s' "$setup") bytes, version ${version})"
