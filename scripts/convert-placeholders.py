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


def spans(text: str):
    """Yields (start, end, raw) for every string literal, ordinary and raw."""
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c == "/" and text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif c == "/" and text.startswith("/*", i):
            j = text.find("*/", i + 2)
            i = n if j < 0 else j + 2
        elif c == "r" and (m := re.match(r'r(#*)"', text[i:])) and not text[i - 1 : i].isalnum():
            hashes = m.group(1)
            start = i + m.end()
            end = text.find('"' + hashes, start)
            if end < 0:
                return
            yield start, end, text[start:end]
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
            yield start, i, "".join(out)
            i += 1
        else:
            i += 1


def renumber(body: str) -> tuple[str, int]:
    """Replaces each `?` outside SQL quotes with the next `$n`."""
    out, number, changed, i = [], 0, 0, 0
    while i < len(body):
        c = body[i]
        if c == "'":
            j = i + 1
            while j < len(body):
                if body[j] == "'":
                    if body.startswith("''", j):
                        j += 2
                        continue
                    j += 1
                    break
                j += 1
            out.append(body[i:j])
            i = j
        elif c == "?":
            m = re.match(r"\?(\d+)", body[i:])
            if m:
                # An explicit `?n` is a deliberate reuse; `$n` is the same parameter.
                explicit = int(m.group(1))
                out.append(f"${explicit}")
                number = max(number, explicit)
                i += m.end()
            else:
                number += 1
                out.append(f"${number}")
                i += 1
            changed += 1
        else:
            out.append(c)
            i += 1
    return "".join(out), changed


def main() -> int:
    write = "--write" in sys.argv[1:]
    files = total = 0
    for root in ROOTS:
        for path in sorted(pathlib.Path(root).rglob("*.rs")):
            if "target" in path.parts:
                continue
            text = path.read_text(encoding="utf-8")
            edits = []
            for start, end, body in spans(text):
                if "?" not in body or not SQL.search(body):
                    continue
                new, changed = renumber(body)
                if changed:
                    edits.append((start, end, new))
            if not edits:
                continue
            files += 1
            total += len(edits)
            print(f"{len(edits):4d}  {path}")
            if write:
                for start, end, new in reversed(edits):
                    text = text[:start] + new + text[end:]
                path.write_text(text, encoding="utf-8")
    verb = "rewrote" if write else "would rewrite"
    print(f"convert-placeholders: {verb} {total} SQL literals in {files} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
