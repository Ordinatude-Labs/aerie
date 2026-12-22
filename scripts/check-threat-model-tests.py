#!/usr/bin/env python3
"""Check that every test named in docs/security/threat-model.md still exists.

The threat model names a test for each invariant. A renamed test leaves a row
pointing at nothing, which is the same failure as naming a phase, one rename
later. This script reads the backticked `module::tests::name` entries in the
threat model and checks that each one is a `#[test]` (or async test) function in
the Rust tree.

Usage: check-threat-model-tests.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
THREAT_MODEL = ROOT / "docs" / "security" / "threat-model.md"

# A named test in the threat model, for example `grant::tests::valid_grant_verifies`.
NAMED_TEST = re.compile(r"`([a-z][a-z0-9_]*)::tests::([a-z0-9_]+)`")
TEST_ATTR = re.compile(r"#\[(?:[A-Za-z0-9_:]+::)?test(?:\([^)]*\))?\]")
FUNCTION = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\("
)


def test_functions() -> set[str]:
    """Returns the names of test functions in crates/**/*.rs."""
    found: set[str] = set()
    for path in (ROOT / "crates").rglob("*.rs"):
        pending_test = False
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            if TEST_ATTR.search(line):
                pending_test = True
                continue
            match = FUNCTION.match(line)
            if match:
                if pending_test:
                    found.add(match.group(1))
                pending_test = False
    return found


def named_tests(text: str) -> list[tuple[str, int, str]]:
    """Returns (module, line number, test name) for every named test."""
    found = []
    for line_number, line in enumerate(text.splitlines(), start=1):
        for match in NAMED_TEST.finditer(line):
            found.append((match.group(1), line_number, match.group(2)))
    return found


def main() -> int:
    text = THREAT_MODEL.read_text(encoding="utf-8")
    named = named_tests(text)
    if not named:
        print("check-threat-model-tests: no named tests found in the threat model")
        return 1
    existing = test_functions()
    missing = [
        f"{THREAT_MODEL.relative_to(ROOT)}:{line}: {module}::tests::{name} is not a test function"
        for module, line, name in named
        if name not in existing
    ]
    if missing:
        print("check-threat-model-tests: a test named in the threat model is missing")
        for problem in missing:
            print(f"  {problem}")
        return 1
    print(
        f"check-threat-model-tests: {len(named)} named test references,"
        " every one exists as a test function"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
