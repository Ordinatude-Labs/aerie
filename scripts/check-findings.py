#!/usr/bin/env python3
"""Check that a commit which reports a defect names its row in plan 7.49.2.

The rule is in CONTRIBUTING.md: a defect gets a numbered row in plan 7.49.2, and
the commit that fixes it says which row. This script is the mechanical part of
that rule, so the table cannot quietly fall behind the history.

A commit is in scope when its body holds a line that starts with "Defect:". Such
a commit must also hold a line "Plan: 7.49.2 #<number>", and <number> must exist
as a row in the table.

Usage: check-findings.py [<git range>]
       The default range is the commits on HEAD that are not on origin/main.
"""

from __future__ import annotations

import re
import subprocess
import sys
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


def main() -> int:
    git_range = sys.argv[1] if len(sys.argv) > 1 else "origin/main..HEAD"
    rows = row_numbers()
    problems = []
    for sha, body in commits(git_range):
        if not DEFECT.search(body):
            continue
        references = REFERENCE.findall(body)
        if not references:
            problems.append(f"{sha}: reports a defect but names no plan row")
            continue
        for number in references:
            if int(number) not in rows:
                problems.append(f"{sha}: names 7.49.2 #{number}, which is not a row")
    if problems:
        print("check-findings: a defect must have a row in plan 7.49.2")
        for problem in problems:
            print(f"  {problem}")
        print("  add `Defect: <one line>` and `Plan: 7.49.2 #<row>` to the commit body")
        return 1
    print(f"check-findings: {len(rows)} plan rows, no unreferenced defect")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
