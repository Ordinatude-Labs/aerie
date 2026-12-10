# Contributing

Status: draft.

Aerie is a single-owner project. Contributions are welcome when they match the design.

## Before you change code

1. Read [docs/plan/implementation-plan.md](docs/plan/implementation-plan.md) for the area you touch.
2. Read the matching document in [docs/](docs/README.md).
3. Check [docs/decisions/](docs/decisions/README.md). A change that contradicts an ADR needs a new ADR.

## Rules

- A behaviour change updates the matching document in the same pull request.
- A new decision gets an ADR. Do not edit an accepted ADR to change its meaning; supersede it.
- A security control needs a test. A control without a test is not done.
- A test asserts the property the code promises, not a sample of it. Three rows in plan 7.49.143,
  7.49.154, and 7.49.155 record the same defect found three ways: an order between two rows written
  in the same second, the assumption that two rows shared a second, and a fragment of a random
  identifier searched for inside another value. When a test needs to know that something happened,
  wait for it with a deadline and fail with the value you saw. When it needs to know that something
  did *not* happen, say how long you waited and why that duration is the property rather than a
  guess. A `sleep` followed by an assertion is the pattern to look twice at.
- Do not add a secret, a real token, a private hostname, or a personal email address to the repository or to a test fixture.
- Write prose in Simplified Technical English: short sentences, active voice, one idea per sentence.
- Commit as the project owner: `Ryan Marrs <rmarrs@gmail.com>`. Every author and committer in the history must be that identity, and `scripts/check-identity.sh` fails on anything else. A work identity does not belong in this repository, and an allow list is the only check that catches a name nobody thought to deny.
- A defect the build finds gets a numbered row in plan section 7.49.2, and the commit that fixes it names the row. Use two lines in the commit body:

  ```
  Defect: <one line, what was wrong and what it broke>
  Plan: 7.49.2 #<row>
  ```

  `scripts/check-findings.py` enforces this on the commits that are not on `origin/main`, and `scripts/check.sh` runs it. A defect that lives only in a commit message is lost on the next clone.

## Commit messages

Use the imperative mood. Describe the change, not the activity. Add the co-author trailer when a tool helped write the change.

A commit that reports a defect also carries `Defect:` and `Plan: 7.49.2 #<row>`. See the rule above.

## Authorship

Every commit is authored by the project identity, `Ryan Marrs <rmarrs@gmail.com>`,
or by a contributor named in `scripts/check-identity.sh`. The rule is an allow
list, so an address that is not named fails the gate: adding one is a decision the
owner makes, not something that arrives with a pull request. Contributors are
added when their first change is accepted, and their author line stays theirs — a
history that misattributes a change is worse than a rule with two names in it.

The hosting service writes its own identity (`noreply@github.com`) into the
committer field when it creates a merge commit, and also when it squashes or
rebases one. The author line is what names the person, so the host address is
accepted as a **committer** on any commit, while the **author** must always be on
the list. A squash merge by a third party still fails, because their address is the
author.

## Continuous integration

Branch scans run **on demand only**, and pull-request scans run automatically.
`scripts/check.sh` is the authoritative gate: it runs the same steps on this
machine, and it is the result to trust while the project is in a build phase. A
hosted runner per push buys nothing when the same commit is pushed several times
an hour and the developer already has the answer locally.

The one exception is a pull request, because that is where a second reader sees
the change and a static analysis comment is worth having before the merge. It
scans and decorates; it is not a gate, and a verdict from it never replaces the
local run.

- `scripts/check.sh` runs the stale-process guard, format, clippy, the workspace
  tests, `cargo deny`, `cargo audit`, the keystore tests, the identity check, the
  findings check, and the UI lint, test, and build.
- **On a machine somebody is using, bound its parallelism.** By default cargo and
  the test harness each take every core, and the gate then competes with the
  person sitting in front of it:

  ```bash
  AERIE_CHECK_JOBS=2 AERIE_CHECK_THREADS=2 bash scripts/check.sh
  ```

  `AERIE_CHECK_JOBS` is cargo's `-j` for clippy, the build, and the tests;
  `AERIE_CHECK_THREADS` is `--test-threads` for every test binary. Both are read
  from the environment, so CI and an idle machine are unchanged. Halving the
  parallelism roughly doubles the wall time, and that is the right trade when the
  alternative is a laptop that stops answering.
- The stale-process guard runs first. `smoke.sh`, `drill.sh`, and the desktop
  scripts start a hub and an agent with a temporary data directory, and a run that
  dies can leave one alive; a leaked hub holds a SQLite lock, and the next gate
  reports `database is locked` as a failure of a tree that is fine (issue #42).
  The guard refuses to start and prints `kill <pid>` for each one.
  `AERIE_ALLOW_STALE=1` continues with a warning. A script that starts a hub or an
  agent must kill it from a single `EXIT` trap: a second `trap … EXIT` replaces
  the first, which is how the leak began.
- `scripts/check.sh --full` also runs the TPM backend in its container. It takes
  minutes, so run it when a change touches the TPM path.
- `.github/workflows/ci.yml`, `keystore.yml`, `tpm.yml`, and `build.yml` stay in
  the repository, correct and working, and can be dispatched by hand from the
  Actions page. `build.yml` scans a branch; `build-pr.yml` runs on a pull request
  and is the one workflow that starts by itself.

The triggers come back at the release phase, when a pull request needs a gate
that does not depend on the author's machine.

### SonarQube findings as issues

A finding that lives only in the Sonar dashboard is a finding nobody has
scheduled. `scripts/sonar-to-issues.py` reads the unresolved issues and creates
one GitHub issue per finding, with the rule, severity, file and line, a link, and
a hidden Sonar key. Running it again skips a finding that is already open, so it
is safe after every scan.

```bash
SONAR_TOKEN=... scripts/sonar-to-issues.py            # the default branch
SONAR_TOKEN=... scripts/sonar-to-issues.py --pr 74    # one pull request
SONAR_TOKEN=... scripts/sonar-to-issues.py --dry-run  # print without creating
```

The script uses the project key in `sonar-project.properties` and
`SONAR_HOST_URL` when it is set. It needs an authenticated `gh`; `--dry-run` does
not. It creates issues under the `sonar` label and never writes a token or a
source line into the issue.

A token can be saved once at `~/.config/aerie/sonar-token` with mode `600`
instead of exporting it for every run. `SONAR_TOKEN_FILE` names another path. The
script reads that file only when `SONAR_TOKEN` is unset, and refuses a file that
another user on the machine can read.

**Timing:** filing is automated by `.github/workflows/sonar-issues.yml`. It scans
the default branch once a day and after a manual dispatch, then creates the
issues. Pull requests are not a trigger: a finding on an open pull request is the
review's job, and the PR scan decorates it already. The script can still be run by
hand for a particular pull request.

## Windows builds

The Windows binaries and the Windows installer are built on Linux, in a
container. No Windows host and no MSVC licence are needed.

```bash
installer/windows/build.sh                 # writes dist/windows/aerie-<version>-setup.exe
DOCKER="sudo -n docker" installer/windows/build.sh
```

The build cross-compiles for `x86_64-pc-windows-gnu` and compiles the Inno Setup
script under Wine. See
[docs/operations/windows-installer.md](docs/operations/windows-installer.md) for
what the installer does, how to sign the artefact, and how to run the build as a
one-shot service in Dokploy.

A Windows build is not part of `scripts/check.sh`: it takes minutes and pulls a
large image. Run it when you touch the agent, the hub, or the installer script.

## Node

The UI needs Node 24 or later. `ui/.nvmrc` and the root `.nvmrc` pin it, and
`ui/package.json` declares `engines.node` and the pnpm version. `scripts/check.sh`
activates nvm, then refuses to continue on an older runtime, so a local result
cannot differ from the pinned one.

## Checks

The exact commands land with Phase 0. The intended set is: `cargo fmt --check`, `cargo clippy --all-targets --all-features`, `cargo test`, `cargo deny check`, `cargo audit`, `pnpm lint`, `pnpm test`.

## Checks that need extra libraries

The TPM backend needs the TSS 2.0 libraries and a TPM. Neither belongs on a
developer host, so both come from a container:

```bash
scripts/tpm-dev.sh build
scripts/tpm-dev.sh test
scripts/tpm-dev.sh cargo clippy -p aerie-store --features tpm --all-targets
```

The default build does not include the TPM backend. See
[devcontainer/tpm/README.md](devcontainer/tpm/README.md).

The credential-store backend needs no system library, so it runs anywhere:

```bash
cargo test -p aerie-store --features keystore

# The desktop Linux variant, which needs libdbus-1-dev and pkg-config.
cargo test -p aerie-store --features keystore-secret-service
```

## License

By contributing, you agree that your contribution is licensed under Apache-2.0.

## Repository settings

`main` is the default branch. The intent is to protect it: direct pushes are rejected and a pull request needs one approval.

Branch protection is not yet enabled. The organization plan does not offer protected branches on a private repository, and the endpoint returns HTTP 403. The rules apply by convention until the plan changes or the repository becomes public. Enable protection before the repository gets a second contributor.

The owner may bypass the rules while the project is at Phase 0.
