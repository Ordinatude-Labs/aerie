#!/usr/bin/env bash
# Creates a local test PKI for the Phase 1 mutual TLS tests.
# The CA and the certificates live in a temporary directory and are never used
# outside a test.
#
# Usage: scripts/test-pki.sh [output-dir]
set -euo pipefail

out="${1:-$(mktemp -d)}"
mkdir -p "$out"
cd "$out"

if ! command -v openssl >/dev/null 2>&1; then
  echo "openssl is required"
  exit 1
fi

# The CA.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -keyout ca.key -out ca.crt -days 2 -subj "/CN=Aerie Test CA" >/dev/null 2>&1

# The hub certificate with a loopback subject alternative name.
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -keyout hub.key -out hub.csr -subj "/CN=127.0.0.1" >/dev/null 2>&1
printf 'subjectAltName=IP:127.0.0.1,DNS:localhost\n' > hub.ext
openssl x509 -req -in hub.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
  -out hub.crt -days 2 -extfile hub.ext >/dev/null 2>&1

# One client certificate per test agent.
for name in agent-a agent-b; do
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
    -keyout "$name.key" -out "$name.csr" -subj "/CN=$name" >/dev/null 2>&1
  openssl x509 -req -in "$name.csr" -CA ca.crt -CAkey ca.key -CAcreateserial \
    -out "$name.crt" -days 2 >/dev/null 2>&1
done

chmod 0600 ./*.key
echo "test PKI written to $out"
