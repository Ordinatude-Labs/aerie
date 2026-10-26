#!/bin/sh
# Aerie for Linux, without a package manager.
#
# The script installs the three binaries from the directory it sits in, creates
# the service user and the state directories, and installs the systemd units.
# It does not enrol the machine and it does not write a secret.
#
# Usage:
#   sudo ./install.sh [--prefix DIR] [--no-service] [--yes] [--dry-run]
#
# --prefix     where the binaries go. Default /opt/aerie.
# --no-service do not install or enable the systemd units.
# --yes        do not ask for confirmation.
# --dry-run    print what would happen and change nothing.
set -eu

prefix=/opt/aerie
service=yes
assume_yes=no
dry_run=no
version="@VERSION@"

here=$(cd "$(dirname "$0")" && pwd)

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) shift; prefix=${1:?--prefix needs a directory} ;;
        --no-service) service=no ;;
        --yes) assume_yes=yes ;;
        --dry-run) dry_run=yes ;;
        --version) echo "aerie ${version}"; exit 0 ;;
        -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install.sh: unknown argument $1" >&2; exit 2 ;;
    esac
    shift
done

if [ "$(id -u)" -ne 0 ]; then
    echo "install.sh: run as root, or with sudo" >&2
    exit 1
fi

for binary in aerie-hub aerie-agent aerie-install; do
    if [ ! -x "${here}/bin/${binary}" ]; then
        echo "install.sh: ${here}/bin/${binary} is missing; run the script from the unpacked archive" >&2
        exit 1
    fi
done

arch=$(uname -m)
case "$arch" in
    x86_64|aarch64) ;;
    *) echo "install.sh: this archive is for x86_64 or aarch64, and this host is ${arch}" >&2; exit 1 ;;
esac

# Verify what is about to be installed, when the archive carries checksums.
if [ -f "${here}/SHA256SUMS" ]; then
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$here" && sha256sum -c SHA256SUMS --quiet) || {
            echo "install.sh: a checksum does not match; do not install this archive" >&2
            exit 1
        }
        echo "install.sh: checksums match"
    else
        echo "install.sh: sha256sum is missing, so the checksums cannot be verified" >&2
        exit 1
    fi
fi

if [ "$assume_yes" = no ] && [ "$dry_run" = no ]; then
    printf 'Install Aerie %s into %s? [y/N] ' "$version" "$prefix"
    read -r answer
    case "$answer" in
        y|Y|yes|YES) ;;
        *) echo "install.sh: nothing was changed"; exit 0 ;;
    esac
fi

run() {
    if [ "$dry_run" = yes ]; then
        echo "would run: $*"
    else
        "$@"
    fi
}

echo "install.sh: aerie ${version} into ${prefix}"

if ! getent group aerie >/dev/null 2>&1; then
    run groupadd --system aerie
fi
if ! getent passwd aerie >/dev/null 2>&1; then
    run useradd --system --gid aerie --home-dir /var/lib/aerie --no-create-home \
        --shell /usr/sbin/nologin --comment "Aerie" aerie
fi

run install -d -m 0755 "$prefix" "$prefix/bin"
for binary in aerie-hub aerie-agent aerie-install; do
    run install -m 0755 "${here}/bin/${binary}" "$prefix/bin/${binary}"
done

# A data directory outside a package: the same layout the package uses.
run install -d -m 0700 -o aerie -g aerie /var/lib/aerie
run install -d -m 0700 -o aerie -g aerie /var/lib/aerie-agent
run install -d -m 0750 -o root -g aerie /etc/aerie

for binary in aerie-hub aerie-agent aerie-install; do
    run ln -sfn "$prefix/bin/${binary}" "/usr/local/bin/${binary}"
done

if [ "$service" = yes ] && [ -d /run/systemd/system ]; then
    run install -d -m 0755 /usr/local/lib/systemd/system
    for unit in aerie-hub aerie-agent; do
        if [ "$dry_run" = yes ]; then
            echo "would install ${unit}.service with ExecStart under ${prefix}/bin"
        else
            sed "s|/usr/bin/|${prefix}/bin/|g" "${here}/systemd/${unit}.service" \
                > "/usr/local/lib/systemd/system/${unit}.service"
            chmod 0644 "/usr/local/lib/systemd/system/${unit}.service"
        fi
    done
    run systemctl daemon-reload
    run systemctl enable aerie-hub.service
fi

if [ "$dry_run" = yes ]; then
    echo "install.sh: dry run, nothing was changed"
    exit 0
fi

cat <<'TXT'
Aerie is installed. Next:

  1. sudo -u aerie aerie-hub --data-dir /var/lib/aerie store init --password-stdin
  2. Store the recovery key that step prints, offline.
  3. sudo systemctl start aerie-hub
  4. sudo tailscale serve --bg http://127.0.0.1:8787
  5. sudo -u aerie aerie-hub --data-dir /var/lib/aerie machine token
  6. sudo -u aerie aerie-agent --config /etc/aerie/agent.json enrol \
       --hub wss://<hub>.<tailnet>.ts.net/agent --token-stdin
  7. sudo systemctl start aerie-agent

The data directory /var/lib/aerie is never removed by this script.
TXT
