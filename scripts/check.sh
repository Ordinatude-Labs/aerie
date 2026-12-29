#!/usr/bin/env bash
# The authoritative check. It runs the same steps as the workflows in
# .github/workflows, on this machine, which is where the work happens.
#
# Usage: scripts/check.sh [--fix] [--full]
#   --fix   format instead of checking the format
#   --full  also run the TPM backend in its container, which takes minutes
#
# Running it on a machine somebody is using: this gate compiles the whole workspace and runs every
# test binary, and by default cargo and the test harness each take every core. On a laptop that is
# the difference between a background job and a machine that stops answering. Two variables bound it,
# and both are read from the environment so CI is unchanged:
#
#   AERIE_CHECK_JOBS=2      cargo's parallel build jobs (passed as -j)
#   AERIE_CHECK_THREADS=2   test threads per binary (passed as --test-threads)
#
#     AERIE_CHECK_JOBS=2 AERIE_CHECK_THREADS=2 bash scripts/check.sh
#
# Halving the parallelism roughly doubles the wall time; on a busy machine that is a bargain.
set -euo pipefail

cd "$(dirname "$0")/.."
fix=0
full=0

# The two bounds above. Empty means "let cargo decide", which is what CI and an idle machine want.
jobs_args=()
if [[ -n "${AERIE_CHECK_JOBS:-}" ]]; then
  jobs_args=(-j "$AERIE_CHECK_JOBS")
fi
test_args=()
if [[ -n "${AERIE_CHECK_THREADS:-}" ]]; then
  test_args=(-- --test-threads "$AERIE_CHECK_THREADS")
fi
for argument in "$@"; do
  case "$argument" in
    --fix) fix=1 ;;
    --full) full=1 ;;
    *) echo "unknown argument: $argument" >&2; exit 2 ;;
  esac
done

# Runs one companion script and names it when it fails.
#
# `set -e` ends the gate on a non-zero status without printing anything, so a failing script used to
# stop the run with the last line being whatever that script happened to print last: a red gate whose
# reason had to be guessed. This says which step failed and exits with its status.
step_script() {
  local name="$1"
  shift
  if ! "$@"; then
    echo "check: the $name step failed (see the output above)" >&2
    exit 1
  fi
}

echo "== stale processes =="
# A script from an earlier run can leave its hub and agent alive, and a leaked hub holds a
# SQLite lock: the next gate then reports "database is locked" as a failure of a tree that
# is fine, which is indistinguishable from a real storage bug (issue #42). The self-test
# proves the guard on a process shaped like the leak, and the guard then refuses to start
# while one is alive. AERIE_ALLOW_STALE=1 continues with a warning.
sh scripts/stale-guard-test.sh
sh scripts/stale-guard.sh

echo "== macos signing =="
# The macOS signing script needs Apple tools, so this gate checks the syntax of the
# installer/macos scripts and runs scripts/macos-signing-test.sh with fake Apple tools.
# The harness proves the fail-closed rules, --check mode, cleanup, and tool order; it does
# not sign, notarise, or staple anything.
for script in installer/macos/*.sh; do
  bash -n "$script"
done
step_script "macos signing" bash scripts/macos-signing-test.sh

echo "== node =="
# The UI needs Node 24. Use nvm when it is there, then refuse to continue on an
# older runtime rather than producing a result that CI would not reproduce.
if [[ -s "${NVM_DIR:-$HOME/.nvm}/nvm.sh" ]]; then
  NVM_DIR="${NVM_DIR:-$HOME/.nvm}"
  # shellcheck disable=SC1090
  . "$NVM_DIR/nvm.sh"
  nvm use --silent >/dev/null 2>&1 || true
fi
if command -v node >/dev/null 2>&1; then
  node_major="$(node -p 'process.versions.node.split(".")[0]')"
  if (( node_major < 24 )); then
    echo "check: Node $(node --version) is too old; this project needs 24 or later" >&2
    echo "  run: nvm use 24" >&2
    exit 1
  fi
  echo "node $(node --version), pnpm $(pnpm --version 2>/dev/null || echo 'not installed')"
fi

echo "== format =="
if [[ $fix -eq 1 ]]; then
  cargo fmt --all
else
  cargo fmt --all --check
fi

echo "== clippy =="
# --all-features is not used: the `tpm` feature needs the TSS 2.0 libraries and
# a TPM. It has its own job in .github/workflows/tpm.yml and runs in
# devcontainer/tpm.
cargo clippy "${jobs_args[@]}" --workspace --all-targets -- -D warnings

echo "== build =="
# The steps below run the binaries — smoke, drill, failover, capture, audio, video, portal — and
# `cargo test` builds test binaries rather than these. Without this step the gate runs whatever
# `target/debug` last held: it failed on correct code once, and the reverse is worse, because a
# green run of a binary nobody rebuilt is a gate that passes code it never ran.
cargo build "${jobs_args[@]}" --workspace --bins

echo "== migrations and plan =="
# A duplicated migration version, a SQLite/Postgres set that has drifted, or a plan row
# that says it is not done without naming evidence is a promise the tree cannot keep.
# The checker proves its own rules first, then checks the tree. Documented commands are
# left to the next step, which calls check-doc-commands.py directly.
step_script "plan checker self-test" python3 scripts/check-plan.py --self-test
step_script "migrations and plan" python3 scripts/check-plan.py --skip-doc-commands

echo "== documented commands =="
# A command named in a guide or drawn by the window is a promise: a wrong word is a refusal a
# person has to debug. The binary is built by now, so it can be asked what its commands are. The
# window's own strings are in the list because one of them named `secrets add`, which never existed.
python3 scripts/check-doc-commands.py

echo "== test =="
# --all-features is not used: the `tpm` feature needs the TSS 2.0 libraries and
# a TPM. It has its own job in .github/workflows/tpm.yml and runs in
# devcontainer/tpm.
#
# The full output goes to a file, because a failing test's message is the only
# thing that makes a red gate useful: a run that fails and is rerun because the
# name was cut off by a pipe is a run nobody learns from. On failure the log is
# kept and its path printed.
test_log="$(mktemp -t aerie-test-XXXXXX.log)"
if ! cargo test "${jobs_args[@]}" --workspace "${test_args[@]}" 2>&1 | tee "$test_log"; then
  echo "check: the test step failed; the full output is in $test_log" >&2
  exit 1
fi
rm -f "$test_log"

echo "== capture =="
# The X11 backend is only real under a display, and no desktop runs this gate, so
# the proof happens in a virtual one. The test returns early without a display.
step_script "capture" bash scripts/capture-check.sh

echo "== audio =="
# The capture is real: it records one second from whatever sound server this machine
# runs, and skips with a message when there is none.
step_script "audio" bash scripts/audio-check.sh

echo "== video =="
# A recording is proved by a decoder that this project does not own: ffprobe and ffmpeg
# over the file the binary wrote.
step_script "video" bash scripts/video-check.sh

echo "== portal =="
# The Wayland backend is a D-Bus call. No compositor runs here, so the gate proves the
# call, the answer, and the file removal against a fake portal on a private session bus.
step_script "portal" bash scripts/portal-check.sh

echo "== eval =="
# The eval harness runs the planner's reply parser and the gate against fixed
# cases, so a prompt or classifier change has a check. It needs no network.
cargo run --quiet -p aerie-eval -- --cases crates/eval/cases/basic.json
cargo run --quiet -p aerie-eval -- --guardrails crates/eval/guardrails.json

echo "== deny =="
# `cargo deny` and not `command -v cargo-deny`: cargo puts `$CARGO_HOME/bin` on the path it gives
# a subcommand, so `cargo deny` runs on a host whose shell PATH does not hold `cargo-deny`. The
# check that asked the shell skipped the whole supply-chain policy on exactly those hosts.
if cargo deny --version >/dev/null 2>&1; then
  cargo deny check
else
  echo "cargo-deny is not installed; skipping. Install with: cargo install cargo-deny --locked"
fi

echo "== audit =="
# Same reason as the deny step above: ask cargo, not the shell.
if cargo audit --version >/dev/null 2>&1; then
  cargo audit --db "${AERIE_AUDIT_DB:-$HOME/.cargo/advisory-db-audit}"
else
  echo "cargo-audit is not installed; skipping. Install with: cargo install cargo-audit --locked"
fi

echo "== keystore =="
# The kernel keyring needs no system library, so this runs on any Linux host.
if [ "$(uname -s)" = "Linux" ]; then
  cargo test -p aerie-store --features keystore keystore:: --quiet
else
  echo "skipping the keystore tests outside Linux"
fi

echo "== ui =="
if command -v pnpm >/dev/null 2>&1; then
  (cd ui && pnpm install --frozen-lockfile && pnpm lint && pnpm test && pnpm build)
else
  echo "pnpm is not installed; skipping the UI checks"
fi

echo "== fuzz targets =="
# The fuzz crate is outside the workspace, so nothing above compiles it. It has
# gone stale once already: a field added to the classifier context left the
# target uncompilable and no check noticed. A fuzz target that does not compile
# is a fuzz target nobody can run.
cargo check --manifest-path fuzz/Cargo.toml --quiet 2>&1 | tail -5
echo "the fuzz targets compile"

echo "== drill =="
# The backup drill backs up a populated store, restores it, and proves the copy
# opens, shows its signed criteria, and verifies its own audit chain. It runs
# here because a backup that does not restore is a control nobody has.
if [ -x target/debug/aerie-hub ] && [ -x target/debug/aerie-install ]; then
  step_script "drill" scripts/drill.sh > /dev/null
  echo "the backup drill passed"
else
  echo "the binaries are not built; skipping the drill"
fi

echo "== smoke =="
# The unit tests use a fake agent and speak the protocol on purpose. This runs the
# two real binaries against each other: enrolment over the wire, the machine
# becoming active, one job dispatched, its output read back, and the chain checked.
# It is the only check that would notice a fleet link that compiles and cannot run.
if [ -x target/debug/aerie-hub ] && [ -x target/debug/aerie-agent ]; then
  step_script "smoke" scripts/smoke.sh > /dev/null
  echo "the hub and agent ran a job end to end"
else
  echo "the binaries are not built; skipping the smoke run"
fi

echo "== container network =="
# Issue #56: a container's network is its job's policy. The unit tests prove the argv; this runs a
# real container and looks at the interfaces inside it, because an argv that is right and a runtime
# that ignores it is the failure worth catching. It skips, with the reason, when there is no runtime
# or no image on this host — the gate never fetches one.
if [ -x target/debug/aerie-hub ] && [ -x target/debug/aerie-agent ]; then
  step_script "container network" bash scripts/container-network.sh
else
  echo "the binaries are not built; skipping the container network proof"
fi

echo "== container lifecycle =="
# Issue #58: Start on a bot's computer wrote `starting` and nothing ever asked a machine to run
# anything. The state machine is proved by unit tests; this proves the machine — a real container
# started through the lifecycle, inspected as running, and gone after a stop. It skips, with the
# reason, when there is no runtime or no image on this host.
if [ -x target/debug/aerie-hub ] && [ -x target/debug/aerie-agent ]; then
  step_script "container lifecycle" bash scripts/container-lifecycle.sh
else
  echo "the binaries are not built; skipping the container lifecycle proof"
fi

echo "== postgres smoke =="
# The whole smoke run against a server. It skips, with the reason, when there is
# no PostgreSQL to run it against.
step_script "postgres smoke" ./scripts/postgres-smoke.sh

echo "== failover =="
# Two hubs on one store: the second is refused, a standby takes the term when the
# leader dies, and a clean stop hands it over at once. Only a real pair of
# processes can show that the lease arbitrates between them.
if [ -x target/debug/aerie-hub ]; then
  step_script "failover" scripts/failover-check.sh > /dev/null
  echo "the hub lease arbitrated between two hubs"
else
  echo "the hub binary is not built; skipping the failover run"
fi

echo "== sbom =="
# The bill of materials is checked here and written by the release script, so a
# change that breaks the generator fails the gate and not the release.
if command -v python3 >/dev/null 2>&1; then
  sbom_out="$(mktemp)"
  python3 scripts/sbom.py --out "$sbom_out"
  python3 - "$sbom_out" <<'PY_SBOM'
import json
import sys

document = json.load(open(sys.argv[1]))
assert document["bomFormat"] == "CycloneDX", document["bomFormat"]
assert document["specVersion"] == "1.5", document["specVersion"]
components = document["components"]
assert components, "the bill of materials holds no component"
for component in components:
    assert component["purl"].startswith("pkg:cargo/"), component
print(f"sbom: {len(components)} components")
PY_SBOM
  rm -f "$sbom_out"
else
  echo "python3 is not installed; skipping the SBOM check"
fi

echo "== identity =="
step_script "identity" ./scripts/check-identity.sh

if [[ $full -eq 1 ]]; then
  echo "== tpm =="
  # The TPM backend needs the TSS 2.0 libraries and a TPM, so it runs in the
  # container. This is the slow part; leave it out unless the TPM path changed.
  scripts/tpm-dev.sh cargo test -p aerie-store --features tpm --quiet
  scripts/tpm-dev.sh pcr-check
fi

echo "== sql placeholders =="
# Postgres rejects `?`. The store's SQL writes `$1`, `$2`, ... so that one code path
# serves both dialects, and this keeps a new query from going back to `?`.
if command -v python3 >/dev/null 2>&1; then
  python3 scripts/sql-placeholders.py --enforce
else
  echo "python3 is not installed; skipping the SQL placeholder check"
fi

echo "== sql dialects =="
# The PostgreSQL migration set is generated from the SQLite one, so the two cannot
# drift: this fails when a migration was added to one dialect alone.
if command -v python3 >/dev/null 2>&1; then
  python3 scripts/sqlite-to-postgres.py --check
else
  echo "python3 is not installed; skipping the dialect check"
fi

echo "== postgres =="
# Both migration sets applied to their own server, then the catalogues compared.
# Skipped, with the reason, when there is no server.
step_script "postgres" ./scripts/postgres-check.sh

echo "== findings =="
# The checker's own rule is proved before it is trusted: a row whose unescaped `|` ends
# its cell must fail, and a row whose pipe is escaped must not.
python3 scripts/check-findings.py --self-test
# A defect must have a row in plan 7.49.2. The range is the commits on this branch
# that are not on origin/main; a checkout without that history is skipped.
python3 scripts/check-findings.py origin/main..HEAD

echo "all checks passed"
