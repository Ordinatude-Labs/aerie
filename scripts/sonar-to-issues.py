#!/usr/bin/env python3
"""Turn unresolved SonarQube findings into GitHub issues.

One issue per finding, deduplicated by the Sonar issue key in a hidden marker in the body. A
finding that is already open is skipped, so running this after every scan does not make a second
copy. The script reads the project key from `sonar-project.properties`.

Usage:
    SONAR_TOKEN=... scripts/sonar-to-issues.py [--pr 74] [--dry-run]

When `SONAR_TOKEN` is unset, the script reads `~/.config/aerie/sonar-token` (or the path in
`SONAR_TOKEN_FILE`). That file must be readable only by the user: mode 600 on a POSIX system.

`SONAR_HOST_URL` defaults to the project's server. `--pr` reads that pull request's analysis instead
of the default branch. `gh` must be authenticated when issues are created; `--dry-run` only prints.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_HOST = "https://sonarqube.ordinatude.dev"
LABEL = "sonar"
TOKEN_FILE = Path(
    os.environ.get(
        "SONAR_TOKEN_FILE",
        str(Path.home() / ".config" / "aerie" / "sonar-token"),
    )
)


def token_from_file() -> str:
    """Reads the saved token, refusing a file other users on the machine can read."""
    try:
        token = TOKEN_FILE.read_text().strip()
    except OSError:
        return ""
    if os.name == "posix":
        mode = TOKEN_FILE.stat().st_mode
        if mode & 0o077:
            print(
                f"{TOKEN_FILE} is readable by other users; run chmod 600 on it",
                file=sys.stderr,
            )
            return ""
    return token


def project_key() -> str:
    for line in (ROOT / "sonar-project.properties").read_text().splitlines():
        if line.startswith("sonar.projectKey="):
            return line.split("=", 1)[1].strip()
    raise SystemExit("sonar-project.properties has no sonar.projectKey")


def fetch(host: str, token: str, project: str, pull_request: str | None) -> list[dict]:
    issues: list[dict] = []
    page = 1
    while True:
        query = {
            "componentKeys": project,
            "resolved": "false",
            "types": "BUG,VULNERABILITY,CODE_SMELL",
            "ps": "500",
            "p": str(page),
        }
        if pull_request:
            query["pullRequest"] = pull_request
        url = f"{host}/api/issues/search?{urllib.parse.urlencode(query)}"
        request = urllib.request.Request(
            url,
            headers={
                "Authorization": f"Bearer {token}",
                "Accept": "application/json",
                "User-Agent": "aerie-sonar-to-issues",
            },
        )
        with urllib.request.urlopen(request, timeout=60) as response:
            body = json.load(response)
        batch = body.get("issues", [])
        issues.extend(batch)
        if len(batch) < 500 or len(issues) >= int(body.get("total", 0)):
            return issues
        page += 1


def gh(*args: str, check: bool = True) -> str:
    result = subprocess.run(
        ["gh", *args],
        cwd=ROOT,
        check=False,
        capture_output=True,
        text=True,
    )
    if check and result.returncode != 0:
        raise SystemExit(result.stderr.strip() or f"gh {' '.join(args)} failed")
    return result.stdout


def already_open(marker: str) -> bool:
    # Listing the label is more reliable than a text search for an HTML comment: the search index
    # may tokenize the marker, while the body check is exact.
    found = gh(
        "issue",
        "list",
        "--state",
        "open",
        "--label",
        LABEL,
        "--limit",
        "200",
        "--json",
        "body",
    )
    for issue in json.loads(found or "[]"):
        if marker in issue.get("body", ""):
            return True
    return False


def ensure_label() -> None:
    gh(
        "label",
        "create",
        LABEL,
        "--color",
        "4a6fa5",
        "--description",
        "Found by SonarQube",
        check=False,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pr", help="read this pull request's analysis instead of the branch")
    parser.add_argument("--dry-run", action="store_true", help="print without creating issues")
    args = parser.parse_args()

    token = os.environ.get("SONAR_TOKEN", "").strip()
    if not token:
        token = token_from_file()
    if not token:
        print(
            f"SONAR_TOKEN is not set and {TOKEN_FILE} is missing or unusable",
            file=sys.stderr,
        )
        return 2
    host = os.environ.get("SONAR_HOST_URL", DEFAULT_HOST).rstrip("/")
    project = project_key()
    issues = fetch(host, token, project, args.pr)
    if not issues:
        scope = f"pull request {args.pr}" if args.pr else "the default branch"
        print(f"SonarQube reports no unresolved issues on {scope}.")
        return 0

    if not args.dry_run:
        ensure_label()
    created = 0
    skipped = 0
    for issue in issues:
        key = issue["key"]
        rule = issue["rule"]
        severity = issue["severity"]
        component = issue["component"].split(":", 1)[-1]
        line = issue.get("line")
        message = issue["message"]
        marker = f"<!-- sonar-key:{key} -->"
        location = component if not line else f"{component}:{line}"
        title = f"Sonar {rule} · {component.rsplit('/', 1)[-1]}" + (
            f":{line}" if line else ""
        )
        body = (
            f"SonarQube found this on `{location}`.\n\n"
            f"- **Rule:** `{rule}`\n"
            f"- **Severity:** {severity}\n"
            f"- **Message:** {message}\n\n"
            f"[Open in SonarQube]({host}/project/issues?id={project}&open={key})\n\n"
            f"{marker}\n"
        )
        if args.dry_run:
            print(f"would create: {title} ({severity}, {rule})")
            created += 1
            continue
        if already_open(marker):
            skipped += 1
            continue
        gh(
            "issue",
            "create",
            "--title",
            title,
            "--body",
            body,
            "--label",
            LABEL,
        )
        created += 1

    print(f"created {created}, skipped {skipped} already open")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
