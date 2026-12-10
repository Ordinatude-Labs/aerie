# Sonar quality gate

This page records what the Sonar analysis looks at, how coverage is supplied, and every
`NOSONAR` suppression the Rust and Python sources carry. The gate runs from
`.github/workflows/build-pr.yml` on each pull request; the branch workflow is
`.github/workflows/build.yml`.

## What is analysed

`sonar-project.properties` excludes only the static design mockups under
`docs/architecture/assets/**`. They are drawings, not product code, and their contrast and
ARIA findings are review notes for a designer.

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

The Python operator scripts under `scripts/`, the hub CLI (`crates/hub/src/cli.rs`), the desktop
Slint wiring and runtime (`crates/desktop/src/lib.rs`, `hub.rs`, `agent.rs`, and its integration
tests), the agent runtime (`crates/agent/**`), and the MCP transports (`crates/mcp/src/http.rs`,
`crates/mcp/src/stdio.rs`) are outside line coverage (`sonar.coverage.exclusions`). The scripts are
checked by their own `--self-test` runs, the CLI by the smoke, drill, failover, and container
scripts, the desktop wiring by the desktop browser check, the agent by the smoke, container, and
failure checks, and the MCP transports by the plugin handshake tests. A coverage number for them
would be zero and would fail every change there. They stay in the analysis; only the coverage
condition ignores them.

There is no TypeScript/Vue coverage in the gate yet. The UI tests in `ui/` run under
Vitest but the project does not install a coverage provider or write an LCOV report, so
the new-code coverage condition still measures those files as uncovered. Adding that is a
separate change: it needs a coverage provider in `ui/package.json`, a Vitest coverage
configuration, and `sonar.javascript.lcov.reportPaths` pointing at its report.

## Suppressions

No function is suppressed. Every cognitive-complexity finding is fixed by extracting helpers;
where a suppression once stood, the note below records that the split happened.

The functions below were split rather than suppressed: `bot_limits::check`,
`mailbox::validate`, `mailbox::send`, `schedules::create`, `profiles::apply`,
`connectors::add`, `connector_adapters::check`, `supervisor::sweep`,
`connectors::change`, `tools::connector_operation`, `cli::run_connector`, `scheduler::tick`,
`desktop::wire_setup`, `desktop::wire_profile`, `desktop::wire_message_groups`, `desktop::wire_lab`,
`desktop::paint_teams`, `desktop::wire_watch`, `squad_workspace::merge_text`,
`squad_workspace::myers`, `squad_workspace::render`, `squad_workspace::tests::applies`,
`connectors::authorise`, `cli::run_lab`,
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
