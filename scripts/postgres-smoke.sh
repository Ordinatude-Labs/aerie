#!/usr/bin/env bash
# Run the smoke script against a PostgreSQL server.
#
# `scripts/smoke.sh` runs the real hub and the real agent. This wraps it: it
# creates a scratch database, points the hub at it with `AERIE_DATABASE_URL`, and
# drops the database afterwards, so nothing is left behind and a second run starts
# from an empty server.
#
# Usage: scripts/postgres-smoke.sh [--keep]
#
#   --keep  Leave the database and the temporary directory, and print both.
#
# Exit code 0 means the smoke run passed on PostgreSQL. Without a reachable server
# the script reports that it was skipped and exits 0, because a gate run on a
# machine with no PostgreSQL must still pass.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)

dsn=${AERIE_PG_TEST:-postgres://aerie:aerie@127.0.0.1/aerie_smoke}
base=${dsn%/*}
name=${dsn##*/}
keep=0
if [ "${1:-}" = "--keep" ]; then
    keep=1
fi

if ! command -v psql >/dev/null 2>&1; then
    echo "postgres-smoke: psql is not installed; skipped"
    exit 0
fi
# A refused login is a setup step and a missing server is nothing to test here: say which, so
# that "skipped" is not read as "there was no server" when there was one and the role was missing.
if ! out=$(psql "$base/postgres" -tAc 'SELECT 1' 2>&1); then
    case "$out" in
        *"authentication failed"*|*"no password supplied"*|*"password authentication"*)
            echo "postgres-smoke: $base answered and refused the login; create the role once:"
            echo "  sudo -u postgres psql -c \"CREATE ROLE aerie LOGIN PASSWORD 'aerie' CREATEDB\""
            ;;
        *)
            echo "postgres-smoke: no server at $base; skipped"
            ;;
    esac
    exit 0
fi

cleanup() {
    if [ "$keep" -eq 1 ]; then
        echo "postgres-smoke: kept the database $name"
        return
    fi
    psql "$base/postgres" -q -c "DROP DATABASE IF EXISTS $name" >/dev/null 2>&1 || true
}
trap cleanup EXIT

cleanup
if ! psql "$base/postgres" -q -c "CREATE DATABASE $name" 2>/dev/null; then
    echo "postgres-smoke: the role cannot create a database; grant CREATEDB and rerun"
    exit 0
fi

cd "$root"
AERIE_DATABASE_URL=$dsn "$here/smoke.sh"
echo "postgres-smoke: the smoke run passed on PostgreSQL"
