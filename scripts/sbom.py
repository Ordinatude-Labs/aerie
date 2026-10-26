#!/usr/bin/env python3
"""Write a CycloneDX 1.5 software bill of materials from Cargo.lock.

Every [[package]] block in the lock file becomes one library component with a
purl of the form pkg:cargo/<name>@<version>. Components are sorted by name and
then version so repeated runs produce the same document.

Usage: sbom.py [--out <path>]
       Without --out the document goes to standard output.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOCK = ROOT / "Cargo.lock"

NAME = re.compile(r'^name = "([^"]*)"$', re.MULTILINE)
VERSION = re.compile(r'^version = "([^"]*)"$', re.MULTILINE)


def components(text: str) -> list[dict[str, str]]:
    """Returns one component for each [[package]] block in the lock file."""
    found = []
    for block in text.split("[[package]]")[1:]:
        name = NAME.search(block)
        version = VERSION.search(block)
        if name is None or version is None:
            raise SystemExit("sbom: a [[package]] block has no name or version")
        found.append(
            {
                "type": "library",
                "name": name.group(1),
                "version": version.group(1),
                "purl": f"pkg:cargo/{name.group(1)}@{version.group(1)}",
            }
        )
    found.sort(key=lambda component: (component["name"], component["version"]))
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description="Write a CycloneDX 1.5 SBOM from Cargo.lock.")
    parser.add_argument("--out", type=Path, help="write the document to this file")
    arguments = parser.parse_args()

    try:
        text = LOCK.read_text(encoding="utf-8")
    except OSError as error:
        raise SystemExit(f"sbom: cannot read {LOCK}: {error.strerror}") from error

    found = components(text)
    if not found:
        raise SystemExit(f"sbom: {LOCK} has no [[package]] block")

    document = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "components": found,
    }
    output = json.dumps(document, indent=2) + "\n"

    if arguments.out is None:
        sys.stdout.write(output)
    else:
        try:
            arguments.out.write_text(output, encoding="utf-8")
        except OSError as error:
            raise SystemExit(f"sbom: cannot write {arguments.out}: {error.strerror}") from error


if __name__ == "__main__":
    main()
