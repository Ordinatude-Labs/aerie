#!/usr/bin/env python3
"""Check that the plan's own rules and the migration sets hold mechanically.

Three promises are easy to make and easy to break silently:

* a migration version is used by one file, and the SQLite and PostgreSQL sets
  name the same files;
* a phase status row that says it is not done names evidence, a missing piece,
  or an issue, so a `partial` row cannot be a shrug;
* a documented `aerie-hub` command is one the built binary has (checked by
  `scripts/check-doc-commands.py`, which this script calls unless told to leave
  it to the gate).

The plan rule is about the work package tables (`Work package | State | Evidence`)
in `docs/plan/phases.md`. A state that starts with `done`, `built`, `complete`,
or `blocked`, or that contains `by decision` or `by design`, is finished enough.
Every other state must carry an evidence cell with a named reference: a path, a
command in backticks, a migration, an ADR, a plan section, or an issue.

A phase with a non-done row should say where its remaining work is tracked. This
script does not call GitHub; it warns when such a phase names no issue URL.

Usage:

    scripts/check-plan.py [--root DIR] [--plan FILE] [--migrations DIR]
                          [--skip-doc-commands] [--binary PATH]
    scripts/check-plan.py --self-test
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_PLAN = Path("docs/plan/phases.md")
DEFAULT_MIGRATIONS = Path("crates/store/migrations")

# A state is done enough when it starts with one of these or names a decision.
DONE_PREFIXES = ("done", "built", "complete", "blocked")
DECIDED = ("by decision", "by design")

# What counts as named evidence in an evidence cell.
REFERENCE = re.compile(
    r"(?:"
    r"https?://\S+"
    r"|\[[^\]]*\]\([^)]+\)"
    r"|#\d+"
    r"|issues/\d+"
    r"|§\s*\d"
    r"|plan\s+§"
    r"|`[^`]+`"
    r"|ADR\s*\d+"
    r"|migration\s+`?\d"
    r"|(?:crates|docs|scripts|ui|installer|fuzz|bundles|devcontainer)/[\w./-]+"
    r")"
)
ISSUE_URL = re.compile(r"https?://(?:www\.)?github\.com/[^\s)]+/issues/\d+")
PHASE_HEADING = re.compile(r"^Phase\s+\d+\s+status$", re.IGNORECASE)
SEPARATOR_CELL = re.compile(r"^:?-{3,}:?$")


def is_done_enough(state: str) -> bool:
    """Whether a state cell says the row is finished or deliberately absent."""
    text = state.strip().strip("`*_ ").lower()
    if text.startswith(DONE_PREFIXES):
        return True
    return any(phrase in text for phrase in DECIDED)


def split_cells(line: str) -> list[str]:
    """The cells of a Markdown table row, keeping an escaped `\\|` inside a cell."""
    text = line.strip()
    if text.startswith("|"):
        text = text[1:]
    if text.endswith("|") and not text.endswith("\\|"):
        text = text[:-1]
    return [cell.strip() for cell in re.split(r"(?<!\\)\|", text)]


def is_separator(line: str) -> bool:
    cells = split_cells(line)
    return bool(cells) and all(SEPARATOR_CELL.match(cell) for cell in cells)


def tables(lines: list[str], first_line: int = 1):
    """Yields (header line number, header cells, rows) for each Markdown table.

    A row is (line number, cells). `first_line` is the 1-based line number of
    `lines[0]` in the file, so a section can be parsed without losing positions.
    """
    index = 0
    while index + 1 < len(lines):
        if lines[index].strip().startswith("|") and is_separator(lines[index + 1]):
            header = split_cells(lines[index])
            rows = []
            row = index + 2
            while row < len(lines) and lines[row].strip().startswith("|"):
                rows.append((first_line + row, split_cells(lines[row])))
                row += 1
            yield first_line + index, header, rows
            index = row
        else:
            index += 1


def column(header: list[str], name: str) -> int | None:
    for index, cell in enumerate(header):
        if cell.strip().strip("`*_ ").lower() == name:
            return index
    return None


def sections(text: str) -> list[tuple[str, int, list[str]]]:
    """The `##` sections of a document, with their heading line and lines."""
    lines = text.splitlines()
    starts = [index for index, line in enumerate(lines) if line.startswith("## ")]
    if not starts:
        return [("", 1, lines)]
    found = []
    for position, start in enumerate(starts):
        end = starts[position + 1] if position + 1 < len(starts) else len(lines)
        title = lines[start].lstrip("# ").strip()
        found.append((title, start + 1, lines[start:end]))
    return found


def table_findings(
    path: Path, header: list[str], rows: list[tuple[int, list[str]]]
) -> tuple[list[str], list[tuple[int, str]], int]:
    """Returns (problems, non-done rows, checked row count) for one phase table."""
    package = column(header, "work package")
    state = column(header, "state")
    evidence = column(header, "evidence")
    if package is None or state is None:
        return [], [], 0
    problems: list[str] = []
    non_done: list[tuple[int, str]] = []
    checked = 0
    for line, cells in rows:
        if state >= len(cells) or package >= len(cells):
            problems.append(f"{path}:{line}: a phase status row is shorter than its header")
            continue
        checked += 1
        if is_done_enough(cells[state]):
            continue
        name = cells[package] or "(unnamed row)"
        non_done.append((line, name))
        proof = cells[evidence].strip() if evidence is not None and evidence < len(cells) else ""
        if not proof:
            problems.append(f"{path}:{line}: `{name}` is `{cells[state]}` with no evidence")
        elif not REFERENCE.search(proof):
            problems.append(
                f"{path}:{line}: `{name}` is `{cells[state]}` with no named"
                f" evidence or issue reference: {proof[:120]}"
            )
    return problems, non_done, checked


def phase_warning(
    path: Path, title: str, heading_line: int, body: str, non_done: list[tuple[int, str]]
) -> str | None:
    """Returns the warning for a phase section whose open rows name no issue."""
    if not non_done or not PHASE_HEADING.match(title) or ISSUE_URL.search(body):
        return None
    lines_named = ", ".join(str(line) for line, _ in non_done[:5])
    more = "" if len(non_done) <= 5 else f" and {len(non_done) - 5} more"
    return (
        f"{path}:{heading_line}: `{title}` has {len(non_done)} non-done"
        f" row(s) at line(s) {lines_named}{more} but names no issue URL"
    )


def plan_findings(path: Path) -> tuple[list[str], list[str], int]:
    """Returns (problems, warnings, checked row count) for the phase tables."""
    text = path.read_text(encoding="utf-8", errors="replace")
    problems: list[str] = []
    warnings: list[str] = []
    checked_rows = 0
    for title, heading_line, lines in sections(text):
        non_done: list[tuple[int, str]] = []
        for header_line, header, rows in tables(lines, heading_line):
            found, open_rows, checked = table_findings(path, header, rows)
            problems.extend(found)
            non_done.extend(open_rows)
            checked_rows += checked
        warning = phase_warning(path, title, heading_line, "\n".join(lines), non_done)
        if warning is not None:
            warnings.append(warning)
    return problems, warnings, checked_rows


def migration_findings(directory: Path) -> list[str]:
    """Duplicate versions in either dialect, and basenames the two do not share."""
    problems: list[str] = []
    postgres = directory / "postgres"
    if not directory.is_dir():
        return [f"{directory}: the migration directory does not exist"]
    if not postgres.is_dir():
        return [f"{postgres}: the PostgreSQL migration directory does not exist"]
    sets = {}
    for label, folder in (("SQLite", directory), ("PostgreSQL", postgres)):
        files = sorted(folder.glob("*.sql"))
        seen: dict[int, str] = {}
        for file in files:
            match = re.match(r"^(\d+)", file.name)
            if not match:
                problems.append(f"{folder}: {file.name} does not start with a version number")
                continue
            version = int(match.group(1))
            if version in seen:
                problems.append(
                    f"{label}: migration version {version:04d} is duplicated by"
                    f" {seen[version]} and {file.name}"
                )
            else:
                seen[version] = file.name
        sets[label] = {file.name for file in files}
    for name in sorted(sets["SQLite"] - sets["PostgreSQL"]):
        problems.append(f"PostgreSQL is missing {name}, which SQLite has")
    for name in sorted(sets["PostgreSQL"] - sets["SQLite"]):
        problems.append(f"SQLite is missing {name}, which PostgreSQL has")
    return problems


def self_test() -> int:
    """Proves the migration and plan rules with temporary files that must fail."""
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        migrations = root / "migrations"
        postgres = migrations / "postgres"
        postgres.mkdir(parents=True)
        (migrations / "0001_initial.sql").write_text("", encoding="utf-8")
        (postgres / "0001_initial.sql").write_text("", encoding="utf-8")
        if migration_findings(migrations):
            print("check-plan --self-test: a matching pair was reported", file=sys.stderr)
            return 1

        (postgres / "0001_duplicate.sql").write_text("", encoding="utf-8")
        found = migration_findings(migrations)
        if not any("duplicated" in problem for problem in found):
            print(f"check-plan --self-test: a duplicate version was not reported: {found}", file=sys.stderr)
            return 1
        if not any("SQLite is missing 0001_duplicate.sql" in problem for problem in found):
            print(f"check-plan --self-test: a one-sided migration was not reported: {found}", file=sys.stderr)
            return 1
        (postgres / "0001_duplicate.sql").unlink()

        good = "\n".join(
            [
                "## Phase 1 status",
                "",
                "Status: in progress. Tracked by https://github.com/example/aerie/issues/7",
                "",
                "| Work package | State | Evidence |",
                "|---|---|---|",
                "| A finished thing | done | `crates/store/src/a.rs` |",
                "| A planned thing | partial | `crates/store/src/b.rs`, plan §7.49.2 |",
                "| A blocked thing | blocked on a package | no host has the SDK |",
                "| A decided absence | by decision | [ADR 0026](../decisions/0026.md) |",
                "",
            ]
        )
        plan = root / "phases.md"
        plan.write_text(good, encoding="utf-8")
        problems, warnings, rows = plan_findings(plan)
        if problems:
            print(f"check-plan --self-test: a good plan was reported: {problems}", file=sys.stderr)
            return 1
        if warnings:
            print(f"check-plan --self-test: a tracked phase warned: {warnings}", file=sys.stderr)
            return 1
        if rows != 4:
            print(f"check-plan --self-test: checked {rows} rows, expected 4", file=sys.stderr)
            return 1

        bad = "\n".join(
            [
                "## Phase 2 status",
                "",
                "| Work package | State | Evidence |",
                "|---|---|---|",
                "| An unfinished thing | partial | still working on it |",
                "| An empty thing | not built |  |",
                "",
            ]
        )
        plan.write_text(bad, encoding="utf-8")
        problems, warnings, _ = plan_findings(plan)
        if len(problems) != 2:
            print(f"check-plan --self-test: bad rows were not both reported: {problems}", file=sys.stderr)
            return 1
        if not any("no named evidence" in problem for problem in problems):
            print(f"check-plan --self-test: an unnamed evidence cell was not reported: {problems}", file=sys.stderr)
            return 1
        if not any("no evidence" in problem for problem in problems):
            print(f"check-plan --self-test: an empty evidence cell was not reported: {problems}", file=sys.stderr)
            return 1
        if len(warnings) != 1 or "no issue URL" not in warnings[0]:
            print(f"check-plan --self-test: a missing issue URL did not warn: {warnings}", file=sys.stderr)
            return 1

    print("check-plan: the migration and plan rules fail on broken files and pass on good ones")
    return 0


def main(argv: list[str]) -> int:
    if argv[:1] == ["--self-test"]:
        return self_test()

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(ROOT))
    parser.add_argument("--plan", default=None)
    parser.add_argument("--migrations", default=None)
    parser.add_argument("--skip-doc-commands", action="store_true")
    parser.add_argument("--binary", default=None)
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    plan = Path(args.plan) if args.plan else root / DEFAULT_PLAN
    if not plan.is_absolute():
        plan = root / plan
    migrations = Path(args.migrations) if args.migrations else root / DEFAULT_MIGRATIONS
    if not migrations.is_absolute():
        migrations = root / migrations

    problems = migration_findings(migrations)
    plan_problems, warnings, rows = plan_findings(plan)
    problems.extend(plan_problems)

    for warning in warnings:
        print(f"check-plan: warning: {warning}", file=sys.stderr)

    if not args.skip_doc_commands:
        command = [sys.executable, str(Path(__file__).parent / "check-doc-commands.py")]
        if args.binary:
            command.extend(["--binary", args.binary])
        result = subprocess.run(command, cwd=root, check=False)
        if result.returncode != 0:
            problems.append("a documented aerie-hub command is not one the binary has")

    if problems:
        print("check-plan: the plan or the migration sets do not hold", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        print(
            "  fix a duplicated or one-sided migration, or name the evidence for a"
            " row that is not done",
            file=sys.stderr,
        )
        return 1

    print(
        f"check-plan: {rows} phase status rows, migrations agree across both dialects"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
