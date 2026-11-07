#!/usr/bin/env python3
"""Check that every `aerie-hub` command named in the documentation exists.

A command name in a guide is a promise: a person copies it, and a wrong word is a
refusal they have to debug. The binary already knows the answer, so this walks its
`--help`, builds the tree of subcommands, and compares it with what the prose says.

Usage:

    scripts/check-doc-commands.py [--binary target/debug/aerie-hub] [paths...]

Exit status is 1 when a documented command is not one the binary has, and 0 when
every command in the documentation was found. Options and arguments are not
checked: this is about the words a person types to reach a command.
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# What is checked: the guide, the operations and security documentation, and the strings the window
# draws. `docs/plan` and `docs/decisions` are left out on purpose: the plan states what is intended
# and the decisions record what was rejected, so a command name there is a proposal and not an
# instruction a person types today.
DEFAULT_PATHS = [
    "README.md",
    "docs/operations",
    "docs/security",
    "crates/desktop/src/surfaces.rs",
    "crates/desktop/ui/app.slint",
]


def subcommands(binary: str, path: list[str]) -> list[str]:
    """The subcommands one command has, as the binary lists them."""
    try:
        out = subprocess.run(
            [binary, *path, "--help"],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    names: list[str] = []
    collecting = False
    for line in out.splitlines():
        if line.startswith("Commands:"):
            collecting = True
            continue
        if collecting:
            if not line.strip():
                break
            if not line.startswith(" "):
                break
            word = line.strip().split(" ", 1)[0]
            if word and word != "help":
                names.append(word)
    return names


def tree(binary: str) -> dict[tuple[str, ...], list[str]]:
    """Every command path the binary knows, to the depth the guide uses."""
    seen: dict[tuple[str, ...], list[str]] = {}
    pending: list[tuple[str, ...]] = [()]
    while pending:
        path = pending.pop()
        if path in seen:
            continue
        found = subcommands(binary, list(path))
        seen[path] = found
        for name in found:
            if len(path) < 3:
                pending.append((*path, name))
    return seen


# A command is written in code, not in prose: an inline span between backticks, or a line of a
# fenced block. Only those are checked, because `aerie-hub` also appears in sentences that name what
# the program is rather than how to reach a command.
INLINE = re.compile(r"`([^`\n]+)`")
FENCED = re.compile(r"^```[a-z]*\n(.*?)^```", re.S | re.M)

# One word of a command path. An option, a placeholder, or a path is not one: those belong to the
# invocation rather than to the command.
WORD = re.compile(r"^[a-z][a-z0-9-]*$")


def spans_in(text: str, markdown: bool) -> list[str]:
    """The pieces of a file that name a command.

    A guide writes one between backticks or in a fenced block. A window says it inside a string,
    where a line is the unit, because the sentence around it is prose either way.
    """
    if not markdown:
        return text.splitlines()
    pieces = [match.group(1) for match in INLINE.finditer(text)]
    for match in FENCED.finditer(text):
        pieces.extend(match.group(1).splitlines())
    return pieces


def paths_in(
    text: str, known: dict[tuple[str, ...], list[str]], markdown: bool = True
) -> list[tuple[str, ...]]:
    """The command paths one file names, including the ones whose words are wrong."""
    everywhere = {word for names in known.values() for word in names}
    found: list[tuple[str, ...]] = []
    for span in spans_in(text, markdown):
        words = [word.strip("$ ") for word in span.split()]
        words = [word for word in words if word]
        if not words or words[0] != "aerie-hub":
            continue
        rest = words[1:]
        if not rest:
            found.append(())
            continue
        # An option, not a command: `aerie-hub --data-dir ...` names the program and a flag.
        if not WORD.match(rest[0]):
            continue
        path: tuple[str, ...] = (rest[0],)
        found.append(path)
        for word in rest[1:]:
            # A word that ends a command word of its own ends the path; anything else is an option,
            # a name, or prose that follows the command.
            if not WORD.match(word):
                break
            names = known.get(path, [])
            if word in names:
                path = (*path, word)
                found.append(path)
            elif word in everywhere:
                # A word the binary uses as a subcommand somewhere, but not here: a guide that names
                # the wrong command, which is what this check exists to find.
                found.append((*path, word))
                break
            else:
                # An argument the command takes, such as the name `schedule add` is given.
                break
    return found


def main(argv: list[str]) -> int:
    binary = str(ROOT / "target" / "debug" / "aerie-hub")
    paths = []
    args = list(argv)
    while args:
        arg = args.pop(0)
        if arg == "--binary" and args:
            binary = args.pop(0)
        else:
            paths.append(arg)
    if not Path(binary).is_file():
        print(f"{binary} is not built; run `cargo build -p aerie-hub` first", file=sys.stderr)
        return 2
    known = tree(binary)
    documents: list[Path] = []
    for entry in paths or DEFAULT_PATHS:
        target = ROOT / entry
        if target.is_dir():
            documents.extend(sorted(target.rglob("*.md")))
        elif target.is_file():
            documents.append(target)
    wrong: list[tuple[Path, tuple[str, ...]]] = []
    for document in documents:
        markdown = document.suffix == ".md"
        text = document.read_text(encoding="utf-8", errors="replace")
        for path in paths_in(text, known, markdown):
            if path in known:
                continue
            wrong.append((document, path))
    for document, path in sorted(set(wrong)):
        try:
            named = document.relative_to(ROOT)
        except ValueError:
            named = document
        print(f"{named}: aerie-hub {' '.join(path)}")
    if wrong:
        print(f"{len(set(wrong))} documented command(s) the binary does not have", file=sys.stderr)
        return 1
    print(f"{len(documents)} documents, every aerie-hub command they name exists")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
