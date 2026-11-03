#!/usr/bin/env python3
"""Counts SQL written with SQLite placeholders, which Postgres rejects.

The `Any` driver does not translate placeholders, so a query written with `?`
is a SQLite query. This walks every Rust string literal, keeps the ones that
look like SQL, and reports those that still use `?`.

    scripts/sql-placeholders.py            # report, always exits 0
    scripts/sql-placeholders.py --enforce   # exit 1 when any is left
"""

from __future__ import annotations

import pathlib
import re
import sys

SQL = re.compile(r"\b(SELECT|INSERT\s+INTO|INSERT\s+OR|UPDATE\s|DELETE\s+FROM|WITH\s)\b", re.I)
ROOTS = ("crates", "scripts")
# An error message can hold an SQL word by accident: "it must start with
# secret://" matches WITH, and its `{text:?}` supplies the question mark. A query
# never holds a Rust format argument, because the values are bound.
FORMAT_ARGUMENT = re.compile(r"\{[^{}]*\}")


def literals(text: str):
    """Yields the body of every string literal, ordinary and raw."""
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c == "/" and text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif c == "/" and text.startswith("/*", i):
            j = text.find("*/", i + 2)
            i = n if j < 0 else j + 2
        elif c == "r" and (m := re.match(r'r(#*)"', text[i:])):
            hashes = m.group(1)
            start = i + m.end()
            end = text.find('"' + hashes, start)
            if end < 0:
                return
            yield text[start:end]
            i = end + 1 + len(hashes)
        elif c == '"':
            start, i, out = i + 1, i + 1, []
            while i < n and text[i] != '"':
                if text[i] == "\\" and i + 1 < n:
                    out.append(text[i : i + 2])
                    i += 2
                    continue
                out.append(text[i])
                i += 1
            yield "".join(out)
            i += 1
        else:
            i += 1


def main() -> int:
    enforce = "--enforce" in sys.argv[1:]
    hits: dict[str, int] = {}
    for root in ROOTS:
        for path in sorted(pathlib.Path(root).rglob("*.rs")):
            if "target" in path.parts:
                continue
            found = 0
            for body in literals(path.read_text(encoding="utf-8", errors="replace")):
                if "?" in body and SQL.search(body) and not FORMAT_ARGUMENT.search(body):
                    found += 1
            if found:
                hits[str(path)] = found
    total = sum(hits.values())
    print(f"sql-placeholders: {total} SQL literals still use `?`, in {len(hits)} files")
    for name, count in sorted(hits.items(), key=lambda kv: (-kv[1], kv[0])):
        print(f"  {count:4d}  {name}")
    if enforce and total:
        print("sql-placeholders: Postgres rejects `?`; every one must become `$1`, `$2`, ...")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
