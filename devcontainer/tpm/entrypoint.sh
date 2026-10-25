#!/bin/sh
# Starts a software TPM 2.0 in the background, then runs the command.
#
# swtpm keeps its state in a temporary directory, so each run starts from a
# clean TPM. That matches a first boot and keeps tests independent.
set -eu

state_dir="${SWTPM_STATE_DIR:-/tmp/swtpm-state}"
port="${SWTPM_PORT:-2321}"

mkdir -p "$state_dir"
rm -f "$state_dir/tpm2-00.permall"

swtpm socket \
  --tpmstate dir="$state_dir" \
  --tpm2 \
  --server "type=tcp,port=$port,bindaddr=127.0.0.1" \
  --ctrl "type=tcp,port=$((port + 1)),bindaddr=127.0.0.1" \
  --flags not-need-init,startup-clear \
  --log level=1 \
  --daemon

# Wait for the socket to accept a connection.
i=0
while [ "$i" -lt 40 ]; do
  if tpm2_getrandom 4 >/dev/null 2>&1; then
    break
  fi
  i=$((i + 1))
  sleep 0.25
done

if ! tpm2_getrandom 4 >/dev/null 2>&1; then
  echo "swtpm did not start on port $port" >&2
  exit 1
fi

echo "software TPM ready on 127.0.0.1:$port"
exec "$@"
