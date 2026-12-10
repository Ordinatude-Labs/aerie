# Sonar quality gate

This page records what the Sonar analysis looks at, how coverage is supplied, and every
`NOSONAR` suppression the Rust and Python sources carry. The gate runs from
`.github/workflows/build-pr.yml` on each pull request; the branch workflow is
`.github/workflows/build.yml`.

## What is analysed

`sonar-project.properties` excludes the static design mockups under
`docs/architecture/assets/**` and the deliberately hostile samples under `fixtures/**`. The
mockups are drawings, not product code, and their contrast and ARIA findings are review notes for
a designer; the fixtures are inert malicious inputs whose security findings are expected by
construction. The UI spec files and test support are also excluded: ESLint and Vitest check them,
and Sonar's rules and coverage measure the application rather than its tests.

No source directory and no rule is excluded from analysis. A finding is fixed or suppressed at
the declaration it belongs to, with the reason written beside it. (`sonar.coverage.exclusions`
takes the operator scripts out of the coverage condition only; see Coverage.)

## Coverage

`sonar.rust.lcov.reportPaths=lcov.info` and the pull-request workflow run:

```sh
cargo llvm-cov --workspace --lcov --output-path lcov.info
```

before the scan. `cargo llvm-cov` is installed with the pinned
`taiki-e/install-action` commit. This is the same `cargo test --workspace` suite CI runs,
so the report is real line coverage and not a subset chosen to raise the number.

The Python operator scripts under `scripts/` are outside line coverage
(`sonar.coverage.exclusions=scripts/**`). They are checked by their own `--self-test` runs in
`scripts/check.sh` and `scripts/sonar-to-issues.py --self-test`, not by a Python test harness, so
a coverage number for them would be zero and would fail every script-only change. Their issues are
still analysed; only the coverage condition ignores them.

TypeScript/Vue coverage is produced by `pnpm test:coverage` in `ui/`: Vitest runs with the
`v8` provider and writes `ui/coverage/lcov.info`, which `sonar.javascript.lcov.reportPaths`
reads. The pull-request workflow installs pnpm and Node 24 and runs that step before the scan, so
a changed UI line is measured rather than counted as uncovered.

## Suppressions

Each suppression is a `NOSONAR` on the exact declaration line, scoped to the
cognitive-complexity rule `S3776` by the reason that follows it. They are technical debt:
prefer extracting a helper when the function can be split without changing its order.

| Declaration | Rule | Why it is suppressed |
|---|---|---|
| `crates/store/src/squad_workspace.rs` `merge_text` | `rust:S3776` | A three-way merge shares one conflict cursor across the base/ours/theirs walk. Splitting it would duplicate that mutable state and make the conflict line numbers harder to follow. |
| `crates/hub/src/scheduler.rs` `tick` | `rust:S3776` | One tick deliberately sequences the failure, missed-window, overlap, routine, and command paths in that order. Extracting them would hide the order that decides whether a run is skipped or fired. |
| `crates/hub/src/cli.rs` `run_connector` | `rust:S3776` | The CLI action table keeps preset, adapter, and connector dispatch in one command surface so the commands and their audit rows stay together. |
| `crates/desktop/src/lib.rs` `wire_setup` | `rust:S3776` | The first-run wizard is one step machine over shared Slint state; the steps and their error messages are intentionally in one callback. |
| `crates/desktop/src/lib.rs` `wire_profile` | `rust:S3776` | The profile callback wires one Slint surface to one route in a fixed order, including the redraw after each answer. |
| `crates/desktop/src/lib.rs` `wire_message_groups` | `rust:S3776` | The group callback wires one Slint surface to one route in a fixed order, including the redraw after each answer. |
| `crates/desktop/src/lib.rs` `wire_lab` | `rust:S3776` | The lab callback wires one Slint surface to one route in a fixed order, including the redraw after each answer. |

The functions below were split rather than suppressed: `bot_limits::check`,
`mailbox::validate`, `mailbox::send`, `schedules::create`, `profiles::apply`,
`connectors::add`, `connector_adapters::check`, `supervisor::sweep`,
`connectors::change`, `tools::connector_operation`, `cli::run_lab`,
`cli::run_message`, `tools::send_message`, `tools::propose_project_switch`,
`tools::route_message`, `subtask::run`, `schedules::check_new_schedule`,
`desktop::paint_subtasks`, and `api::chat`, plus
`plan_findings` in `scripts/check-plan.py`. `supervisor::sweep` and
`cli::run_lab` needed a second split when the first left them over the
threshold.

## Remaining local limits

The Sonar gate itself can only be re-evaluated by the server after a push. Locally we run
`cargo fmt`, `cargo clippy`, `cargo test`, `pnpm test`, `pnpm build`, and `pnpm lint`;
those prove the code compiles and behaves, not that the server accepts every finding.
