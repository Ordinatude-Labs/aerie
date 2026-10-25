#!/bin/sh
# Proves that the TPM PCR policy bites.
#
# 1. Seal the master key with the PCR policy in place.
# 2. Unseal it. This must work, and the key must be identical.
# 3. Extend PCR 7, which is the PCR that the policy covers.
# 4. Unseal again. This must fail.
#
# Run inside the container: scripts/tpm-dev.sh pcr-check
set -eu

hub=./target/debug/aerie-hub
data=/tmp/aerie-pcr-check
failed=0

rm -rf "$data"
mkdir -p "$data"
chmod 700 "$data"

printf 'a long test password\n' | $hub --data-dir "$data" store init --password-stdin >/dev/null 2>&1
before=$(sha256sum "$data/master.key" | cut -d' ' -f1)
$hub --data-dir "$data" key tpm-enrol >/dev/null 2>&1

rm "$data/master.key"
if $hub --data-dir "$data" key tpm-unlock >/dev/null 2>&1; then
  echo "clean PCR: unseal allowed"
else
  echo "clean PCR: unseal refused, which is wrong" >&2
  failed=1
fi

after=$(sha256sum "$data/master.key" | cut -d' ' -f1)
if [ "$before" = "$after" ]; then
  echo "clean PCR: key is identical"
else
  echo "clean PCR: key differs" >&2
  failed=1
fi

tpm2_pcrextend 7:sha256=0000000000000000000000000000000000000000000000000000000000000001 >/dev/null 2>&1
rm -f "$data/master.key"

if $hub --data-dir "$data" key tpm-unlock >/dev/null 2>&1; then
  echo "changed PCR: unseal allowed, so the policy did not apply" >&2
  failed=1
else
  echo "changed PCR: unseal refused as required"
fi

rm -rf "$data"
[ "$failed" -eq 0 ] || exit 1
echo "PCR policy check passed"
