#!/usr/bin/env bash
# Applies both migration sets to their own server and compares the catalogues.
#
# The SQLite set is applied by the test itself, in memory. The PostgreSQL set is
# applied to a scratch database that this script creates and drops, so the
# comparison starts from an empty server and a leftover schema cannot make it
# pass. Without a reachable server the check reports that it was skipped: a gate
# run on a machine with no PostgreSQL must still pass.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)

dsn=${AERIE_PG_TEST:-postgres://aerie:aerie@127.0.0.1/aerie_pg_check}
base=${dsn%/*}
name=${dsn##*/}

if ! command -v psql >/dev/null 2>&1; then
    echo "postgres-check: psql is not installed; skipped"
    exit 0
fi

# A refused login is a setup step and a missing server is nothing to test here: say which, so
# that "skipped" is not read as "there was no server" when there was one and the role was missing.
if ! out=$(psql "$base/postgres" -tAc 'SELECT 1' 2>&1); then
    case "$out" in
        *"authentication failed"*|*"no password supplied"*|*"password authentication"*)
            echo "postgres-check: $base answered and refused the login; create the role once:"
            echo "  sudo -u postgres psql -c \"CREATE ROLE aerie LOGIN PASSWORD 'aerie' CREATEDB\""
            ;;
        *)
            echo "postgres-check: no server at $base; skipped"
            ;;
    esac
    exit 0
fi

cleanup() {
    psql "$base/postgres" -q -c "DROP DATABASE IF EXISTS $name" >/dev/null 2>&1 || true
}
trap cleanup EXIT

cleanup
if ! psql "$base/postgres" -q -c "CREATE DATABASE $name" 2>/dev/null; then
    echo "postgres-check: the role cannot create a database; grant CREATEDB and rerun"
    exit 0
fi

cd "$root"
AERIE_PG_TEST=$dsn cargo test -p aerie-store the_two_dialects_have_the_same_catalogue \
    -- --nocapture
# Every test that touches the server starts from an empty database, because they
# share one and each of them creates the owner.
cleanup
psql "$base/postgres" -q -c "CREATE DATABASE $name"
AERIE_PG_TEST=$dsn cargo test -p aerie-store _on_postgres -- --nocapture
echo "postgres-check: both migration sets applied and the catalogues agree"
