#!/usr/bin/env bash
# Runs the same checks as .github/workflows/ci.yml.
# Usage: scripts/check.sh [--fix]
set -euo pipefail

cd "$(dirname "$0")/.."
fix=0
if [[ "${1:-}" == "--fix" ]]; then
  fix=1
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
cargo clippy --workspace --all-targets -- -D warnings

echo "== test =="
# --all-features is not used: the `tpm` feature needs the TSS 2.0 libraries and
# a TPM. It has its own job in .github/workflows/tpm.yml and runs in
# devcontainer/tpm.
cargo test --workspace

echo "== deny =="
if command -v cargo-deny >/dev/null 2>&1; then
  cargo deny check
else
  echo "cargo-deny is not installed; skipping. Install with: cargo install cargo-deny --locked"
fi

echo "== audit =="
if command -v cargo-audit >/dev/null 2>&1; then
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

echo "== identity =="
./scripts/check-identity.sh

echo "== findings =="
# A defect must have a row in plan 7.49.2. The range is the commits on this branch
# that are not on origin/main; a checkout without that history is skipped.
python3 scripts/check-findings.py origin/main..HEAD

echo "all checks passed"
