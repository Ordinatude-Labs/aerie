# PR Review: chore: Add SonarQube integration to scan all branches and pull requests

**PR #:** 1
**Link:** https://github.com/Ordinatude-Labs/aerie/pull/1
**Work Item:** none linked; the PR body is one line, "Add SonarQube integration to scan all branches and pull requests."
**Reviewed:** 2026-10-30

---

## Summary

The change adds a GitHub Actions workflow that runs the SonarQube scanner, and a
`sonar-project.properties` naming the project key. The scan itself works: the server at
`sonarqube.ordinatude.dev` has already analysed this pull request and posted a quality gate
comment. Two files, 30 lines, no application code touched.

The purpose is right and the mechanism is right. What needs a decision is the trigger: this is
the only workflow in the repository that runs by itself, and `CONTRIBUTING.md` and
`docs/plan/phases.md` both say the hosted workflows run on demand only until the release phase.
Everything else is small.

---

## Feedback

### .github/workflows/build.yml (lines 3-8)

**Issue:** correctness
**Comment:** The triggers contradict the repository's stated CI policy. `CONTRIBUTING.md`
("Continuous integration", lines 36-42) says the hosted workflows run **on demand only**,
because a commit is pushed several times an hour and `scripts/check.sh` already has the answer
locally; `.github/workflows/ci.yml` carries the same note and is dispatched by hand. `on:
push:` with no branch filter also runs once per branch, and this repository pushes a session
branch per task, so the run count is not "one per pull request".

Two ways to resolve it, and this is the owner's call rather than mine:

- keep the policy and match `ci.yml`: `on: workflow_dispatch:` only, dispatched before a
  release; or
- change the policy deliberately: filter `push` to `main` (`push: { branches: [main] }`),
  keep `pull_request`, and update the two documents in the same change so the rule and the
  workflow agree.

**Pattern captured?:** new — worth a line in `CONTRIBUTING.md` naming `build.yml` either way

---

### .github/workflows/build.yml (line 9)

**Issue:** security
**Comment:** The job declares no `permissions:`, so the `GITHUB_TOKEN` it receives has whatever
the repository default is, which is read/write in many organisations. The scan needs to read
the repository and nothing more. `ci.yml` sets `permissions: contents: read`; the same line here
costs nothing and keeps the workflow from being a write-capable token in a file that runs on
its own.

**Pattern captured?:** already covered in `ci.yml` — copy the block

---

### .github/workflows/build.yml (line 9)

**Issue:** maintainability
**Comment:** There is no `concurrency:` group, so every push to a branch leaves its own scan
queued behind the previous one. `ci.yml` has the pattern to copy:

```yaml
concurrency:
  group: sonar-${{ github.ref }}
  cancel-in-progress: true
```

The job also has no `timeout-minutes`. The commented-out quality gate block sets five; the job
that runs the scan sets none, so a stuck scanner holds a runner for the six-hour default.

**Pattern captured?:** already covered in `ci.yml`

---

### .github/workflows/build.yml (line 6)

**Issue:** maintainability
**Comment:** With `push` unfiltered and `pull_request` also enabled, each pull request update
that is a push to the branch runs the scan twice: once for `push`, once for
`pull_request`. Filtering `push` to `main` leaves one analysis per event and makes the two
triggers mean different things — `main` after merge, and the pull-request decoration.

**Pattern captured?:** one-off

---

### .github/workflows/build.yml (line 29) and sonar-project.properties (line 1)

**Issue:** style
**Comment:** Both new files end without a final newline, which the diff shows twice. Every other
YAML and properties file in the repository ends with one.

**Pattern captured?:** one-off

---

## Note, not a finding

The scan runs without building anything, so for the Rust half it reports size, duplication, and
the quality gate's default rules only — the gate comment on the pull request shows "No data
about coverage". Real Rust findings need a build step and
`sonar.rust.clippy.reportPaths=cargo-clippy.json` from
`cargo clippy --message-format=json`. That is a bigger change than this PR and it costs runner
minutes, so it is a suggestion for a later pull request, not a request on this one.

`sonar.organization` is not needed: the server is self-hosted, not SonarCloud, and the existing
scan proves it. `fetch-depth: 0` is correct — the scanner needs history for the SCM blame data.

---

## Verdict

- [ ] Approve
- [x] Approve with suggestions
- [ ] Request changes

Nothing here is dangerous, and the workflow does what it says. The trigger question is a
documentation-and-policy decision the owner has to make; the permissions, concurrency, and
newline items are three lines of YAML.
