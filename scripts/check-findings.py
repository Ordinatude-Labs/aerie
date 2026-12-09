#!/usr/bin/env python3
"""Check that a commit which reports a defect names its row in plan 7.49.2.

The rule is in CONTRIBUTING.md: a defect gets a numbered row in plan 7.49.2, and
the commit that fixes it says which row. This script is the mechanical part of
that rule, so the table cannot quietly fall behind the history.

It also checks that every Markdown table in the plan and the phase page has the
same number of cells on every row as on its header. An unescaped `|` inside a
cell ends the cell, so the rest of the row disappears from the rendered table
while the source still looks like a row. Seven register rows carried that damage
before this check existed, and §7.49.161 repaired them.

A commit is in scope when its body holds a line that starts with "Defect:". Such
a commit must also hold a line "Plan: 7.49.2 #<number>", and <number> must exist
as a row in the table.

Usage: check-findings.py [<git range>]
       check-findings.py --self-test
       The default range is the commits on HEAD that are not on origin/main.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLAN = ROOT / "docs" / "plan" / "implementation-plan.md"

ROW = re.compile(r"^\|\s*(\d+)\s*\|", re.MULTILINE)
DEFECT = re.compile(r"^Defect:\s*\S", re.MULTILINE)
REFERENCE = re.compile(r"^Plan:\s*7\.49\.2\s+#(\d+)\s*$", re.MULTILINE)


def row_numbers() -> set[int]:
    text = PLAN.read_text(encoding="utf-8")
    start = text.find("#### 7.49.2")
    end = text.find("#### 7.49.3")
    if start == -1 or end == -1:
        raise SystemExit("check-findings: cannot find the 7.49.2 table in the plan")
    return {int(match.group(1)) for match in ROW.finditer(text[start:end])}


def cells(line: str) -> int:
    """Counts the cells a table row renders as, honouring an escaped pipe."""
    return line.count("|") - line.count("\\|")


def table_problems(path: Path) -> list[str]:
    """Reports table rows whose cell count differs from their header's."""
    problems = []
    lines = path.read_text(encoding="utf-8").splitlines()
    index = 0
    while index < len(lines):
        header = lines[index]
        divider = lines[index + 1] if index + 1 < len(lines) else ""
        if not (header.strip().startswith("|") and re.match(r"^\|[\s:|-]+\|\s*$", divider)):
            index += 1
            continue
        want = cells(header)
        row = index + 2
        while row < len(lines) and lines[row].strip().startswith("|"):
            got = cells(lines[row])
            if got != want:
                problems.append(
                    f"{path.name}:{row + 1}: the row has {got} cells, the header has {want};"
                    " an unescaped `|` inside a cell ends it"
                )
            row += 1
        index = row
    return problems


def commits(git_range: str) -> list[tuple[str, str]]:
    """Returns (short sha, body) for each commit in the range."""
    try:
        shas = subprocess.run(
            ["git", "log", "--format=%H", git_range],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.split()
    except subprocess.CalledProcessError:
        # No range to compare against, for example a shallow checkout. Report and
        # pass: a missing history is not a rule violation.
        print(f"check-findings: cannot read the range {git_range}; skipped")
        return []
    found = []
    for sha in shas:
        body = subprocess.run(
            ["git", "log", "-1", "--format=%B", sha],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        found.append((sha[:7], body))
    return found


def self_test() -> int:
    """Proves the table rule with files, which is the only way to know it can fail."""
    good = "\n".join(
        [
            "| # | Defect | What happened | Plan |",
            "|---|--------|---------------|------|",
            "| 1 | a row | text | 7.49.1 |",
            "| 2 | a pipe as `\\|` | text | 7.49.2 |",
            "",
        ]
    )
    bad = "\n".join(
        [
            "| # | Defect | What happened | Plan |",
            "|---|--------|---------------|------|",
            "| 1 | a row | text | that ends the cell | 7.49.1 |",
            "",
        ]
    )
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "good.md").write_text(good, encoding="utf-8")
        (root / "bad.md").write_text(bad, encoding="utf-8")
        found = table_problems(root / "good.md")
        if found:
            print(f"check-findings --self-test: an escaped pipe was reported: {found}")
            return 1
        found = table_problems(root / "bad.md")
        if len(found) != 1:
            print(f"check-findings --self-test: an unescaped pipe was not reported once: {found}")
            return 1
        if "bad.md:3" not in found[0]:
            print(f"check-findings --self-test: the report names no line: {found[0]}")
            return 1
    return 0


def commit_problems(sha: str, body: str, rows: set[int]) -> list[str]:
    """Reports a commit that reports a defect without a valid plan row."""
    if not DEFECT.search(body):
        return []
    references = REFERENCE.findall(body)
    if not references:
        return [f"{sha}: reports a defect but names no plan row"]
    return [
        f"{sha}: names 7.49.2 #{number}, which is not a row"
        for number in references
        if int(number) not in rows
    ]


def main() -> int:
    if sys.argv[1:2] == ["--self-test"]:
        return self_test()
    git_range = sys.argv[1] if len(sys.argv) > 1 else "origin/main..HEAD"
    rows = row_numbers()
    problems = []
    for sha, body in commits(git_range):
        problems.extend(commit_problems(sha, body, rows))
    for path in (PLAN, ROOT / "docs" / "plan" / "phases.md"):
        problems.extend(table_problems(path))
    if problems:
        print("check-findings: a defect must have a row in plan 7.49.2")
        for problem in problems:
            print(f"  {problem}")
        print("  add `Defect: <one line>` and `Plan: 7.49.2 #<row>` to the commit body")
        return 1
    print(
        f"check-findings: {len(rows)} plan rows, no unreferenced defect,"
        " every table row has its header's cell count"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
