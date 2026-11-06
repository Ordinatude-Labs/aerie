#!/bin/sh
# Refuses to run the gate while a script from an earlier run is still alive.
#
# Issue #42. `smoke.sh`, `drill.sh`, and the desktop scripts start a hub and an agent
# with a temporary data directory, and a run that fails partway can leave them behind.
# The next gate then meets a SQLite lock and reports
#
#   storage error: error returned from database: (code: 517) database is locked
#
# as a failure of the tree under test, which is indistinguishable from a real storage
# bug. It cost two full gate runs to tell apart, so the gate now looks first.
#
# The check is narrow on purpose: only a process whose executable is named `aerie-hub`
# or `aerie-agent` *and* whose arguments name a temporary data directory, because that
# is what a script leaves behind. A developer's own hub, with a real data directory, is
# not the gate's business.
#
# Usage:
#   sh scripts/stale-guard.sh            # exit 1 with the list when one is found
#   AERIE_ALLOW_STALE=1 sh scripts/stale-guard.sh   # warn and continue
set -eu

# Prints one line per stale process: pid, executable name, data directory.
stale_processes() {
  # `ps` output is not parsed by column here, because a path may hold a space. The
  # executable name comes from the last component of argv[0], and the data directory
  # from the `--data-dir` argument when it is present.
  ps -eo pid=,args= 2>/dev/null | while read -r pid args; do
    case "$args" in
      *aerie-hub*|*aerie-agent*) ;;
      *) continue ;;
    esac
    exe=$(printf '%s\n' "$args" | awk '{print $1}')
    case "$exe" in
      */aerie-hub|aerie-hub|*/aerie-agent|aerie-agent) ;;
      *) continue ;;
    esac
    data_dir=""
    previous=""
    for word in $args; do
      if [ "$previous" = "--data-dir" ]; then
        data_dir=$word
        break
      fi
      previous=$word
    done
    # A temporary data directory is what a script leaves behind. An empty one means the
    # default directory, which is a real installation, and a real path is a developer's
    # own hub: neither is the gate's business.
    case "$data_dir" in
      /tmp/*|/var/folders/*) ;;
      *) continue ;;
    esac
    printf '%s\t%s\t%s\n' "$pid" "$(basename "$exe")" "$data_dir"
  done
}

found=$(stale_processes)
if [ -z "$found" ]; then
  exit 0
fi

echo "stale-guard: a process from an earlier run is still alive:" >&2
printf '%s\n' "$found" | while IFS='	' read -r pid name dir; do
  echo "  pid $pid  $name  --data-dir $dir" >&2
done

if [ "${AERIE_ALLOW_STALE:-0}" = "1" ]; then
  echo "stale-guard: continuing because AERIE_ALLOW_STALE=1" >&2
  exit 0
fi

echo "stale-guard: stop them, then run again:" >&2
printf '%s\n' "$found" | while IFS='	' read -r pid _name _dir; do
  echo "  kill $pid" >&2
done
echo "stale-guard: a leaked hub holds a SQLite lock, and the failure it causes reads as a" >&2
echo "  storage error on a tree that is fine (issue #42)." >&2
exit 1
