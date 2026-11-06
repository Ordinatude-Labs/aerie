# 0027: FreeBSD is not a supported platform in this version

Status: accepted. This record closes a row and carries one script change.

Parent: [docs/README.md](../README.md).

## Context

The Phase 12 row says "partial, and FreeBSD is closed as unprovable on the appliance". That
sentence is a decision with a status around it. This record checks the claim and makes the decision.

The appliance `ics360-defender` is a FreeBSD 14.0-CURRENT machine. §7.49.92 records it: it has no
`cc`, no `clang`, no `gcc`, and no `/usr/bin/ld`. Its only package repository cannot be read, and the
official `FreeBSD` repository is disabled. Nothing links without a linker, so the platform was never
built.

The workspace host has no route either.

- `rustup target list --installed` prints one line: `x86_64-unknown-linux-gnu`.
- `cargo check --target x86_64-unknown-freebsd -p aerie-core` fails inside a dependency, before a
  crate of this workspace is read: `error[E0463]: can't find crate for 'core'`, with the note "the
  `x86_64-unknown-freebsd` target may not be installed". The exit status is 101.
- No cross C toolchain exists. `clang --target=x86_64-unknown-freebsd -c` fails with
  `fatal error: 'bits/libc-header-start.h' file not found` and exit status 1, because the host has no
  FreeBSD sysroot. `libsqlite3-sys` 0.30.1 builds the bundled SQLite with `cc`. A FreeBSD check
  therefore needs a C compiler for the target, even when the Rust standard library is present.

Nothing in the tree is FreeBSD-specific. `grep -rn 'target_os = "freebsd"' --include=*.rs .` finds no
match. The platform branches are `cfg(target_os = "linux")` and `cfg(unix)`. The workspace forbids
`unsafe` code (`unsafe_code = "forbid"`), so every platform control calls an external program or a
safe crate.

Those controls do not exist on FreeBSD, and the tree already says so at run time.

- `sandbox::enforcement` returns `Enforcement::None`, with the reason "rlimits, no_new_privs,
  Landlock, and seccomp are Linux features".
- `egress::probe` returns `isolated: false`, with the reason "network namespaces are a Linux
  feature".
- `container::runtime` returns "no container runtime found: install podman (preferred) or docker".
- `pty` needs `setsid --ctty` from util-linux and refuses a terminal without it.
- The display tests are Linux-only in this build.

One place claimed support: `scripts/acceptance.sh`. Its header said "FreeBSD everything except the
Linux-only sandbox tests", and its `case` statement grouped `FreeBSD|Darwin` under one skip. The agent
has no compile-time refusal for FreeBSD, but no host here has built it. The controls above are not
"the Linux-only sandbox tests": the sandbox, the egress namespace, the container runtime, and the
display are all absent. The claim was wrong.

## Decision

**FreeBSD is not a supported platform for this version.** The row is a decision, not a deferral.
Nothing is scheduled for the platform, and no later version is promised.

`scripts/acceptance.sh` refuses the platform by name. It prints one `refused` line that names the
missing controls and this record, then exits 1 before the build starts. A result on FreeBSD cannot
read as a partial pass.

The platform-specific controls are refused by name at run time, not silently absent. A person who
builds the agent from source gets a binary. `doctor` then reports the missing sandbox in its own
words, and a job that needs a control is refused.

## Consequences

- `bash scripts/acceptance.sh` on FreeBSD prints `acceptance: platform FreeBSD x86_64`, then one
  `refused` line, then exits 1. The build, the tests, and the smoke run do not start.
- A local job is refused by default. The default `egress` mode is `netns`, and the wrapper refuses
  every job when the probe cannot isolate a network namespace.
- The `doctor` egress check fails with "network namespaces are a Linux feature" and the fix "enable
  unprivileged user namespaces, or every job will be refused".
- An operator can set `egress` to `off` and run a job. The job then has the machine's network and
  rlimits only. The `doctor` sandbox check warns "rlimits, no_new_privs, Landlock, and seccomp are
  Linux features" and offers "run the agent on Linux to get sandbox limits".
- A container job is refused unless the operator installs podman or docker. Neither is part of
  FreeBSD base, and this tree does not test either there.
- A terminal is refused. The transport calls `setsid --ctty` from util-linux, and FreeBSD base does
  not provide util-linux.
- The hub and the web UI are unaffected. [ADR 0024](0024-desktop-app-out-of-scope.md) already sends
  every OS to the web UI.
- No installer exists for FreeBSD, and `docs/operations/linux-packages.md` already says "FreeBSD is
  not packaged".
- **If a host appears**, the evidence changes and the design does not. A stock FreeBSD 14.x install
  or VM with `pkg install rust`, clang, and a display can build and run the binary. The sandbox then
  needs Capsicum, a jail, or a dedicated user, and the egress policy needs pf rules. That work is a
  new record that supersedes this one, and `scripts/acceptance.sh` gains a FreeBSD branch with its own
  evidence.

## Alternatives considered

- **Support FreeBSD in this version.** Rejected: no host here can build it or run it, and a control
  without a test is not done.
- **Keep the row "partial" and test what compiles.** Rejected: "partial" names an increment, and no
  host exists to make one. The old skip also hid four missing controls behind one sentence about
  sandbox tests.
- **Remove FreeBSD from every document and say nothing.** Rejected: silence looks like an oversight.
  A person would meet the refusal in the code with no reason beside it. A named refusal and this
  record cost less than a support report.
- **Cross-compile in a container or under emulation.** Rejected for this version: no FreeBSD
  container image runs here, the host has no cross C toolchain, and an emulated run would not prove
  the controls that are the point.

## References

- The Phase 12 row, "Cross-platform acceptance on Windows and FreeBSD", in [phases.md](../plan/phases.md)
- Plan §7.49.92 (the appliance that cannot link), §7.49.203 (this decision), and row 231 of §7.49.2
- [ADR 0024](0024-desktop-app-out-of-scope.md), which sends every OS to the web UI
- Issue #16
- `scripts/acceptance.sh` and `crates/agent/src/sandbox.rs`
