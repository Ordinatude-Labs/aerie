#!/usr/bin/env python3
"""Rewrites `?` placeholders in SQL literals to `$1`, `$2`, ... in place.

Postgres rejects `?`; SQLite accepts `$n`, and because the numbers are assigned
in the order the placeholders appear, the binding order is the same as it was.

    scripts/convert-placeholders.py --check    # report what would change
    scripts/convert-placeholders.py --write    # rewrite the files
"""

from __future__ import annotations

import pathlib
import re
import sys

SQL = re.compile(r"\b(SELECT|INSERT\s+INTO|INSERT\s+OR|UPDATE\s|DELETE\s+FROM|WITH\s)\b", re.I)
ROOTS = ("crates",)


def end_of_line_comment(text: str, i: int, n: int) -> int:
    """Returns the index of the newline that ends the `//` comment at `i`."""
    j = text.find("\n", i)
    return n if j < 0 else j


def end_of_block_comment(text: str, i: int, n: int) -> int:
    """Returns the index after the `/*` comment that starts at `i`."""
    j = text.find("*/", i + 2)
    return n if j < 0 else j + 2


def ordinary_literal(text: str, i: int, n: int) -> tuple[int, int, str]:
    """Returns (start, end, raw) for the literal whose opening quote is at `i`."""
    start, i, out = i + 1, i + 1, []
    while i < n and text[i] != '"':
        if text[i] == "\\" and i + 1 < n:
            out.append(text[i : i + 2])
            i += 2
            continue
        out.append(text[i])
        i += 1
    return start, i, "".join(out)


def spans(text: str):
    """Yields (start, end, raw) for every string literal, ordinary and raw."""
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c == "/" and text.startswith("//", i):
            i = end_of_line_comment(text, i, n)
        elif c == "/" and text.startswith("/*", i):
            i = end_of_block_comment(text, i, n)
        elif c == "r" and (m := re.match(r'r(#*)"', text[i:])) and not text[i - 1 : i].isalnum():
            start = i + m.end()
            end = text.find('"' + m.group(1), start)
            if end < 0:
                return
            yield start, end, text[start:end]
            i = end + 1 + len(m.group(1))
        elif c == '"':
            start, end, raw = ordinary_literal(text, i, n)
            yield start, end, raw
            i = end + 1
        else:
            i += 1


def quoted(body: str, i: int) -> int:
    """Returns the index just past the SQL string literal whose quote is at `i`."""
    j = i + 1
    while j < len(body):
        if body[j] == "'":
            if body.startswith("''", j):
                j += 2
                continue
            return j + 1
        j += 1
    return j


def placeholder(body: str, i: int, number: int) -> tuple[str, int, int]:
    """Returns the replacement for the `?` at `i`, the highest number, and the next index."""
    m = re.match(r"\?(\d+)", body[i:])
    if m:
        # An explicit `?n` is a deliberate reuse; `$n` is the same parameter.
        explicit = int(m.group(1))
        return f"${explicit}", max(number, explicit), i + m.end()
    number += 1
    return f"${number}", number, i + 1


def renumber(body: str) -> tuple[str, int]:
    """Replaces each `?` outside SQL quotes with the next `$n`."""
    out, number, changed, i = [], 0, 0, 0
    while i < len(body):
        c = body[i]
        if c == "'":
            j = quoted(body, i)
            out.append(body[i:j])
            i = j
        elif c == "?":
            text, number, i = placeholder(body, i, number)
            out.append(text)
            changed += 1
        else:
            out.append(c)
            i += 1
    return "".join(out), changed


def rewritten(text: str) -> list[tuple[int, int, str]]:
    """Returns the edits one file needs, in the order the literals appear."""
    edits = []
    for start, end, body in spans(text):
        if "?" not in body or not SQL.search(body):
            continue
        new, changed = renumber(body)
        if changed:
            edits.append((start, end, new))
    return edits


def rewrite_file(path: pathlib.Path, write: bool) -> int:
    """Rewrites one file's SQL literals, and returns how many it changed."""
    text = path.read_text(encoding="utf-8")
    edits = rewritten(text)
    if not edits:
        return 0
    print(f"{len(edits):4d}  {path}")
    if write:
        for start, end, new in reversed(edits):
            text = text[:start] + new + text[end:]
        path.write_text(text, encoding="utf-8")
    return len(edits)


def main() -> int:
    write = "--write" in sys.argv[1:]
    files = total = 0
    for root in ROOTS:
        for path in sorted(pathlib.Path(root).rglob("*.rs")):
            if "target" in path.parts:
                continue
            changed = rewrite_file(path, write)
            if changed:
                files += 1
                total += changed
    verb = "rewrote" if write else "would rewrite"
    print(f"convert-placeholders: {verb} {total} SQL literals in {files} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
