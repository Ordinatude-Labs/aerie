#!/usr/bin/env python3
"""Turn unresolved SonarQube findings into GitHub issues.

One issue per finding, deduplicated by a hidden marker in the body and by the title. A finding
that is already open is skipped, so running this after every scan does not make a second copy.
The Sonar issue key is not used for this: the same finding was seen with two different keys on
consecutive scans, and the title names the stable part (rule and location). The script reads the
project key from `sonar-project.properties`.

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
import re
import subprocess
import sys
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_HOST = "https://sonarqube.ordinatude.dev"
LABEL = "sonar"
STILL_HERE = "still here"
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


def findings_in(issues: list[dict]) -> tuple[set[str], set[str]]:
    """Returns the markers and titles of the issues in `issues`."""
    markers: set[str] = set()
    titles: set[str] = set()
    for issue in issues:
        titles.add(issue.get("title", ""))
        body = issue.get("body", "")
        for marker in re.findall(r"<!-- sonar-(?:key|finding):[^>]+ -->", body):
            markers.add(marker)
    return markers, titles


def open_labelled() -> list[dict]:
    """Returns every open labelled issue.

    A Sonar issue key is not stable across analyses: the same finding was seen with two
    different keys on consecutive daily scans. The stable identity is the location and rule
    that the title already names, so the title is matched too. The limit is high on purpose:
    a limit smaller than the backlog made the first scan miss its own earlier issues and file
    a second copy of every finding past the limit.
    """
    found = gh(
        "issue",
        "list",
        "--state",
        "open",
        "--label",
        LABEL,
        "--limit",
        "10000",
        "--json",
        "number,title,body",
    )
    return json.loads(found or "[]")


def open_findings() -> tuple[set[str], set[str]]:
    """Returns the markers and titles of every open labelled issue."""
    return findings_in(open_labelled())


def close_candidates(issues: list[dict], current_titles: set[str]) -> list[int]:
    """Returns the open Sonar-filed issues whose finding the scan no longer reports.

    An issue without a Sonar marker is somebody's own work and is never closed, and an issue
    whose title is still reported is the finding itself.
    """
    candidates: list[int] = []
    for issue in issues:
        body = issue.get("body", "")
        if "<!-- sonar-key:" not in body and "<!-- sonar-finding:" not in body:
            continue
        if issue.get("title", "") in current_titles:
            continue
        candidates.append(issue["number"])
    return candidates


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


def self_test() -> int:
    """Checks the dedup rules and exits without a token."""
    markers, titles = findings_in(
        [
            {
                "title": "Sonar rust:S3776 · plan.rs:539",
                "body": "<!-- sonar-key:one -->",
            },
            {
                "title": "Sonar rust:S3776 · plan.rs:539",
                "body": "<!-- sonar-key:two -->",
            },
            {
                "title": "Sonar rust:S3776 · apply.rs:48",
                "body": "<!-- sonar-finding:rust:S3776:crates/x/apply.rs:48 -->",
            },
        ]
    )
    assert len(titles) == 2, titles
    assert "<!-- sonar-key:one -->" in markers
    assert "<!-- sonar-finding:rust:S3776:crates/x/apply.rs:48 -->" in markers
    assert close_candidates(
        [
            {"number": 1, "title": STILL_HERE, "body": "<!-- sonar-key:a -->"},
            {"number": 2, "title": STILL_HERE, "body": "<!-- sonar-finding:b -->"},
            {"number": 3, "title": "mine", "body": "no marker"},
        ],
        {STILL_HERE},
    ) == []
    assert close_candidates(
        [{"number": 4, "title": "gone", "body": "<!-- sonar-key:c -->"}],
        {STILL_HERE},
    ) == [4]
    print("sonar-to-issues: the title absorbs a changed key, both markers parse, and only filed findings close")
    return 0


def finding_title(issue: dict) -> str:
    """The title names the stable identity: the rule and the location."""
    component = issue["component"].split(":", 1)[-1]
    line = issue.get("line")
    return f"Sonar {issue['rule']} · {component.rsplit('/', 1)[-1]}" + (
        f":{line}" if line else ""
    )


def finding_marker(issue: dict) -> str:
    """The marker names the same identity in a form a later run can match."""
    component = issue["component"].split(":", 1)[-1]
    line = issue.get("line")
    return f"<!-- sonar-finding:{issue['rule']}:{component}:{line or 0} -->"


def finding_body(issue: dict, host: str, project: str, marker: str) -> str:
    """The issue body: where, what rule, what it says, and the Sonar link."""
    component = issue["component"].split(":", 1)[-1]
    line = issue.get("line")
    location = component if not line else f"{component}:{line}"
    return (
        f"SonarQube found this on `{location}`.\n\n"
        f"- **Rule:** `{issue['rule']}`\n"
        f"- **Severity:** {issue['severity']}\n"
        f"- **Message:** {issue['message']}\n\n"
        f"[Open in SonarQube]({host}/project/issues?id={project}&open={issue['key']})\n\n"
        f"{marker}\n"
    )


def token_for_scan() -> str:
    """The token from the environment, or the saved file."""
    return os.environ.get("SONAR_TOKEN", "").strip() or token_from_file()


def file_issues(
    issues: list[dict],
    host: str,
    project: str,
    known_markers: set[str],
    known_titles: set[str],
    dry_run: bool,
) -> tuple[int, int]:
    """Files the findings that no open issue names. Returns created and skipped counts."""
    created = 0
    skipped = 0
    for issue in issues:
        title = finding_title(issue)
        marker = finding_marker(issue)
        if dry_run:
            print(f"would create: {title} ({issue['severity']}, {issue['rule']})")
            created += 1
            continue
        if title in known_titles or marker in known_markers:
            skipped += 1
            continue
        gh(
            "issue",
            "create",
            "--title",
            title,
            "--body",
            finding_body(issue, host, project, marker),
            "--label",
            LABEL,
        )
        known_titles.add(title)
        known_markers.add(marker)
        created += 1
    return created, skipped


def close_gone(current_titles: set[str], dry_run: bool) -> int:
    """Closes the filed issues whose finding the scan no longer reports."""
    candidates = close_candidates(open_labelled(), current_titles)
    for number in candidates:
        if dry_run:
            print(f"would close: #{number}")
        else:
            gh("issue", "close", str(number), "--reason", "not planned")
    return len(candidates)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pr", help="read this pull request's analysis instead of the branch")
    parser.add_argument("--dry-run", action="store_true", help="print without creating issues")
    parser.add_argument("--self-test", action="store_true", help="check the dedup rules and exit")
    parser.add_argument(
        "--close-fixed",
        action="store_true",
        help="close filed issues whose finding the scan no longer reports",
    )
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if args.close_fixed and args.pr:
        print("--close-fixed reads the default branch; it cannot be used with --pr", file=sys.stderr)
        return 2

    token = token_for_scan()
    if not token:
        print(
            f"SONAR_TOKEN is not set and {TOKEN_FILE} is missing or unusable",
            file=sys.stderr,
        )
        return 2
    host = os.environ.get("SONAR_HOST_URL", DEFAULT_HOST).rstrip("/")
    project = project_key()
    issues = fetch(host, token, project, args.pr)
    current_titles = {finding_title(issue) for issue in issues}
    if not issues:
        scope = f"pull request {args.pr}" if args.pr else "the default branch"
        print(f"SonarQube reports no unresolved issues on {scope}.")
        return 0

    if args.dry_run:
        known_markers, known_titles = set(), set()
    else:
        ensure_label()
        known_markers, known_titles = open_findings()
    created, skipped = file_issues(
        issues, host, project, known_markers, known_titles, args.dry_run
    )
    print(f"created {created}, skipped {skipped} already open")
    if args.close_fixed:
        closed = close_gone(current_titles, args.dry_run)
        if not args.dry_run:
            print(f"closed {closed} no longer reported")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
