#!/bin/sh
# Back up a populated store, restore it, and prove the copy works.
#
# This is the drill that docs/operations/backup-and-restore.md describes, run
# from a script so it can be part of the gate and not only of memory. It writes
# everything under a temporary directory and removes it, so it never touches an
# installation.
#
# Usage: scripts/drill.sh [--keep]
#
#   --keep  Leave the temporary directory and print its path.
#
# Exit code 0 means the copy restored, the restored store opened, and its audit
# chain verified. Any other exit code means the drill failed and the message
# says which step.
set -eu

prog=drill.sh
keep=0
case "${1:-}" in
  --keep) keep=1 ;;
  -h|--help)
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  "") ;;
  *)
    echo "$prog: unknown argument: $1" >&2
    exit 2
    ;;
esac

# Every path is relative to the repository root.
cd "$(dirname "$0")/.."
root="$PWD"

hub="$root/target/debug/aerie-hub"
install="$root/target/debug/aerie-install"
if [ ! -x "$hub" ] || [ ! -x "$install" ]; then
  echo "$prog: build the binaries first: cargo build -p aerie-hub -p aerie-installer" >&2
  exit 1
fi

work="$(mktemp -d)"
cleanup() {
  if [ "$keep" -eq 1 ]; then
    echo "kept: $work"
  else
    rm -rf "$work"
  fi
}
trap cleanup EXIT INT TERM

step() {
  printf '== %s ==\n' "$1"
}

step "populate"
mkdir -p "$work/src"
printf '%s\n' "a long enough passphrase 1" | \
  "$hub" store init --data-dir "$work/src" --password-stdin >/dev/null 2>&1
i=1
while [ "$i" -le 20 ]; do
  "$hub" task add --data-dir "$work/src" "drill task $i" >/dev/null
  i=$((i + 1))
done
"$hub" criteria add --data-dir "$work/src" --project drill \
  --text "a criterion" --positive-case "it passes" --negative-case "it fails" \
  AC-DRILL-001 >/dev/null
"$hub" criteria sign --data-dir "$work/src" --project drill >/dev/null
tasks_before="$("$hub" task list --data-dir "$work/src" | tail -n +2 | wc -l)"
[ "$tasks_before" -eq 20 ] || {
  echo "$prog: the source store holds $tasks_before tasks and not 20" >&2
  exit 1
}

step "backup"
"$install" keygen --out "$work" >/dev/null
"$hub" backup --data-dir "$work/src" --to "$work/taken" \
  --signing-key "$work/aerie-release.key" --json > "$work/backup.json"
[ -f "$work/taken.enc" ] || {
  echo "$prog: the backup wrote no ciphertext" >&2
  exit 1
}
[ -f "$work/taken.sig" ] || {
  echo "$prog: the backup wrote no signature" >&2
  exit 1
}

step "restore"
"$hub" restore --data-dir "$work/src" --from "$work/taken.enc" \
  --to "$work/restored.db" --signing-key "$work/aerie-release.pub" \
  --json > "$work/restore.json"

step "use the copy"
mkdir -p "$work/hub"
install -m 600 "$work/restored.db" "$work/hub/aerie.db"
install -m 600 "$work/src/master.key" "$work/hub/master.key"
tasks_after="$("$hub" task list --data-dir "$work/hub" | tail -n +2 | wc -l)"
[ "$tasks_after" -eq "$tasks_before" ] || {
  echo "$prog: the copy holds $tasks_after tasks and the source held $tasks_before" >&2
  exit 1
}
"$hub" criteria show --data-dir "$work/hub" --project drill > "$work/criteria.out"
grep -q "criteria_hash" "$work/criteria.out" || {
  echo "$prog: the copy shows no signed criteria set" >&2
  exit 1
}

step "audit chain"
"$hub" audit verify --data-dir "$work/hub" >/dev/null 2>&1 || {
  echo "$prog: the audit chain of the copy does not verify" >&2
  exit 1
}

echo "drill ok: $tasks_after tasks, a signed criteria set, and a verified chain"
