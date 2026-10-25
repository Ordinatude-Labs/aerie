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
- Do not add a secret, a real token, a private hostname, or a personal email address to the repository or to a test fixture.
- Write prose in Simplified Technical English: short sentences, active voice, one idea per sentence.

## Commit messages

Use the imperative mood. Describe the change, not the activity. Add the co-author trailer when a tool helped write the change.

## Checks

The exact commands land with Phase 0. The intended set is: `cargo fmt --check`, `cargo clippy --all-targets --all-features`, `cargo test`, `cargo deny check`, `cargo audit`, `pnpm lint`, `pnpm test`.

## License

By contributing, you agree that your contribution is licensed under Apache-2.0.

## Repository settings

`main` is the default branch. The intent is to protect it: direct pushes are rejected and a pull request needs one approval.

Branch protection is not yet enabled. The organization plan does not offer protected branches on a private repository, and the endpoint returns HTTP 403. The rules apply by convention until the plan changes or the repository becomes public. Enable protection before the repository gets a second contributor.

The owner may bypass the rules while the project is at Phase 0.
