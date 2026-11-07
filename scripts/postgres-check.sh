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

if ! command -v psql >/dev/null 2>&1; then
    echo "postgres-check: psql is not installed; skipped"
    exit 0
fi

# psql and sqlx do not agree on a default port: Debian's psql is a wrapper that connects to the local
# cluster's port, and sqlx uses 5432 unless the URL says otherwise — so a precheck and a test written
# from the same unported URL can reach two different servers. The port the precheck reaches is
# therefore read *from* the precheck and put in the DSN the test uses, so both name the same one.
probe=postgres://aerie:aerie@127.0.0.1/postgres
if [ -n "${AERIE_PG_TEST:-}" ]; then
    # The DSN names the scratch database, which does not exist yet, so the precheck asks the
    # maintenance database on the same server.
    probe=${AERIE_PG_TEST%/*}/postgres
fi

# A refused login is a setup step and a missing server is nothing to test here: say which, so
# that "skipped" is not read as "there was no server" when there was one and the role was missing.
if ! out=$(psql "$probe" -tAc "SELECT current_setting('port')" 2>&1); then
    case "$out" in
        *"authentication failed"*|*"no password supplied"*|*"password authentication"*)
            echo "postgres-check: $probe answered and refused the login; create the role once:"
            echo "  sudo -u postgres psql -c \"CREATE ROLE aerie LOGIN PASSWORD 'aerie' CREATEDB\""
            ;;
        *)
            echo "postgres-check: no server at $probe; skipped"
            ;;
    esac
    exit 0
fi
port=$(printf '%s' "$out" | tr -d '[:space:]')
dsn=${AERIE_PG_TEST:-postgres://aerie:aerie@127.0.0.1:$port/aerie_pg_check}
base=${dsn%/*}
name=${dsn##*/}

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
