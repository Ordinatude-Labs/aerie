#!/usr/bin/env bash
# Runs a command inside the TPM build and test container.
#
# Usage:
#   scripts/tpm-dev.sh build
#   scripts/tpm-dev.sh test
#   scripts/tpm-dev.sh <command> [args...]
#
# The repository is mounted at /src/aerie. The host Cargo registry and the host
# target directory are reused, so a second run is fast.
set -euo pipefail

cd "$(dirname "$0")/.."
repo="$PWD"
image="${AERIE_TPM_IMAGE:-aerie-tpm-dev}"

# Docker needs root here because the user is not in the docker group. Set
# DOCKER="docker" if the user has direct access.
docker_cmd="${DOCKER:-sudo -n docker}"

case "${1:-test}" in
  build)
    # The build context is the repository root, so the Dockerfile can see
    # devcontainer/tpm/entrypoint.sh.
    $docker_cmd build -t "$image" -f devcontainer/tpm/Dockerfile .
    exit 0
    ;;
  test)
    shift || true
    set -- cargo test -p aerie-store --features tpm "$@"
    ;;
  pcr-check)
    # Proves that the PCR policy bites: the key unseals with the original PCR 7
    # value and is refused after PCR 7 changes.
    set -- sh /src/aerie/devcontainer/tpm/pcr-check.sh
    ;;
esac

# Run as the host user so files under target/ are not owned by root.
exec $docker_cmd run --rm \
  --user "$(id -u):$(id -g)" \
  --volume "$repo:/src/aerie" \
  --volume "${CARGO_HOME:-$HOME/.cargo}:/cargo" \
  --workdir /src/aerie \
  --env CARGO_TERM_COLOR=always \
  --env CARGO_HOME=/cargo \
  --env HOME=/tmp/home \
  --env RUSTUP_HOME=/usr/local/rustup \
  --env CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" \
  "$image" "$@"
