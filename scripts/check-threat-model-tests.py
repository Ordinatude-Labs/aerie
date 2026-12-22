#!/usr/bin/env python3
"""Check that every test named in docs/security/threat-model.md exists in its module.

The threat model names a test for each invariant. A renamed test, or a test
widened or moved without updating the row, leaves a row pointing at nothing.
This script reads the backticked `module::tests::name` entries in the threat
model and checks that each one is a `#[test]` (or async test) function in a Rust
file whose stem is the named module. A wrong module prefix fails with the
expected file.

Usage: check-threat-model-tests.py [--self-test]
"""

from __future__ import annotations

import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
THREAT_MODEL = ROOT / "docs" / "security" / "threat-model.md"

# A named test in the threat model, for example `grant::tests::valid_grant_verifies`.
NAMED_INNER = re.compile(r"([a-z][a-z0-9_]*)::tests::([a-z][a-z0-9_]*)")
BACKTICK = re.compile(r"`([^`]*)`")
TEST_ATTR = re.compile(r"#\[(?:[A-Za-z0-9_:]+::)?test(?:\([^)]*\))?\]")
FUNCTION = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\("
)


def parse_named_tests(text: str) -> tuple[list[tuple[str, int, str]], list[str]]:
    """Returns (module, line, test name) entries and unmatched-reference problems."""
    found: list[tuple[str, int, str]] = []
    problems: list[str] = []
    for line_number, line in enumerate(text.splitlines(), start=1):
        matched = 0
        bad_span = False
        for span in BACKTICK.finditer(line):
            inner = span.group(1)
            if "::tests::" not in inner:
                continue
            match = NAMED_INNER.fullmatch(inner)
            if match is None:
                problems.append(
                    f"line {line_number}: unmatched test reference `{inner}`;"
                    " expected `module::tests::name`"
                )
                bad_span = True
                continue
            found.append((match.group(1), line_number, match.group(2)))
            matched += inner.count("::tests::")
        total = line.count("::tests::")
        if total != matched and not bad_span:
            problems.append(
                f"line {line_number}: a `::tests::` reference is not a backticked"
                " `module::tests::name`"
            )
    return found, problems


def test_functions(crates: Path) -> list[tuple[Path, str, str]]:
    """Returns (path, module, test name) for every Rust test function under crates."""
    found: list[tuple[Path, str, str]] = []
    for path in crates.rglob("*.rs"):
        if not path.is_file():
            continue
        module = path.stem if path.stem != "mod" else path.parent.name
        pending_test = False
        text = path.read_text(encoding="utf-8", errors="replace")
        for line in text.splitlines():
            rest = line
            while True:
                attr = TEST_ATTR.search(rest)
                if attr is None:
                    break
                pending_test = True
                rest = rest[attr.end() :]
            match = FUNCTION.match(rest)
            if match is None:
                continue
            if pending_test:
                found.append((path, module, match.group(1)))
            pending_test = False
    return found


def module_paths(crates: Path, module: str) -> list[Path]:
    """Returns the Rust files that could define a module with this name."""
    paths = []
    for path in crates.rglob("*.rs"):
        if not path.is_file():
            continue
        name = path.parent.name if path.stem == "mod" else path.stem
        if name == module:
            paths.append(path)
    return sorted(paths)


def check(root: Path) -> tuple[list[str], int]:
    """Returns (problems, named test count) for one root tree."""
    threat_model = root / "docs" / "security" / "threat-model.md"
    crates = root / "crates"
    text = threat_model.read_text(encoding="utf-8")
    named, parse_problems = parse_named_tests(text)
    problems = [
        f"{threat_model.relative_to(root)}: {problem}" for problem in parse_problems
    ]
    if not named and not parse_problems:
        problems.append(
            f"{threat_model.relative_to(root)}: no named tests found in the threat model"
        )
    functions = test_functions(crates)
    by_module: dict[str, set[str]] = {}
    by_name: dict[str, list[Path]] = {}
    for path, module, name in functions:
        by_module.setdefault(module, set()).add(name)
        by_name.setdefault(name, []).append(path)
    for module, line, name in named:
        location = f"{threat_model.relative_to(root)}:{line}"
        if name in by_module.get(module, set()):
            continue
        expected = module_paths(crates, module)
        expected_text = (
            ", ".join(str(path.relative_to(root)) for path in expected)
            if expected
            else f"a file named {module}.rs"
        )
        if name in by_name:
            found_text = ", ".join(
                str(path.relative_to(root)) for path in sorted(by_name[name])
            )
            problems.append(
                f"{location}: {module}::tests::{name} is in the wrong module;"
                f" expected {expected_text}, found in {found_text}"
            )
        else:
            problems.append(
                f"{location}: {module}::tests::{name} is not a test function;"
                f" expected {expected_text}"
            )
    return problems, len(named)


def self_test() -> int:
    """Proves the checker against synthetic files that must pass and fail."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "docs" / "security").mkdir(parents=True)
        (root / "crates").mkdir()
        model = root / "docs" / "security" / "threat-model.md"
        (root / "crates" / "alpha.rs").write_text(
            "#[test]\nfn works() {}\n\n#[test] fn inline_works() {}\n",
            encoding="utf-8",
        )
        (root / "crates" / "beta.rs").write_text(
            "#[test]\nfn misplaced() {}\n", encoding="utf-8"
        )

        def run(text: str) -> tuple[list[str], int]:
            model.write_text(text, encoding="utf-8")
            return check(root)

        problems, count = run(
            "`alpha::tests::works` and `alpha::tests::inline_works`\n"
        )
        if problems or count != 2:
            print(
                "check-threat-model-tests --self-test: a good fixture failed:"
                f" count={count} problems={problems}"
            )
            return 1

        problems, _ = run("`alpha::tests::absent`\n")
        if not any("absent" in problem and "not a test function" in problem for problem in problems):
            print(
                "check-threat-model-tests --self-test: a missing test was not reported:"
                f" {problems}"
            )
            return 1

        problems, _ = run("`alpha::tests::misplaced`\n")
        if not any(
            "misplaced" in problem
            and "wrong module" in problem
            and "alpha.rs" in problem
            and "beta.rs" in problem
            for problem in problems
        ):
            print(
                "check-threat-model-tests --self-test: a wrong module was not reported"
                f" with the expected path: {problems}"
            )
            return 1

        problems, _ = run("`alpha::tests::`\n")
        if not any("unmatched test reference" in problem for problem in problems):
            print(
                "check-threat-model-tests --self-test: an unmatched path was not reported:"
                f" {problems}"
            )
            return 1
    return 0


def main() -> int:
    if sys.argv[1:2] == ["--self-test"]:
        return self_test()
    problems, count = check(ROOT)
    if problems:
        print("check-threat-model-tests: a test named in the threat model is wrong or missing")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print(
        f"check-threat-model-tests: {count} named test references,"
        " every one exists in its module"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
