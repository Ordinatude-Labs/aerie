# 0024: The desktop app is out of scope for this version because no host here can build one

Status: superseded by [ADR 0030](0030-native-desktop-app.md). The reason it gave was false: it measured GTK and WebKit, which Tauri needs, and concluded that no desktop application could be built here.

Parent: [docs/README.md](../README.md).

## Context

Phase 10 names a Tauri 2 desktop app. The phase table moved that item to "Deferred to a later version"
with a reason: this host cannot build or run one, because it needs a webview, a desktop toolchain, and
a target to launch the result on. This record checks that reason.

On 2026-11-05 the workspace host answered as follows.

- **A target exists.** `DISPLAY=:0`, `WAYLAND_DISPLAY` is unset, `xdpyinfo -display :0` reports X.Org
  21.1.11, `/usr/bin/Xvfb` exists, and `/dev/dri` holds two cards and two render nodes.
- **The webview runtime exists, and its build files do not.** `libwebkit2gtk-4.1.so.0` (2.52.6) and
  `libgtk-3.so.0` (3.24.41) are installed. `pkg-config --exists gtk+-3.0` and `pkg-config --exists
  webkit2gtk-4.1` both exit 1. No `.pc` file exists for GTK, WebKit, or libsoup.
  `/usr/include/gtk-3.0` and `/usr/include/webkitgtk-4.1` are absent, and a probe fails with
  `gtk/gtk.h: No such file or directory`. `apt-cache policy` reports `libwebkit2gtk-4.1-dev` and
  `libgtk-3-dev` as `Installed: (none)`.
- **The desktop toolchain does not exist.** `which cargo-tauri` finds nothing, and `cargo tauri`
  prints `error: no such command: tauri`. No manifest in the workspace names `tauri`, and `Cargo.lock`
  holds no `tauri` entry.
- **The container route is closed.** `/usr/bin/docker` exists, but `docker version` reports
  `permission denied` on `/var/run/docker.sock`.

The plan asks for more than a window. §10 and the Phase 10 gate require a bundled UI, keyring storage,
native notifications, tray status, a minimal allowlist, and no remote content. A webview pointed at the
hub address is the one shape the gate refuses.

The UI already exists in `ui/`, and the hub serves it. Every phase names the web UI first.

## Decision

**The desktop app is out of scope for this version.** The row is a decision and not a deferral: nothing
is scheduled for it, and no later version is promised.

Two facts support the decision.

1. **No host in this workspace can build it.** The build needs `libgtk-3-dev`, `libwebkit2gtk-4.1-dev`,
   and a Tauri crate set. This project does not install packages system-wide, so the build cannot happen
   here.
2. **It adds a second surface, not a feature.** The UI it would wrap is served by the hub, and the gate
   requires that UI to be bundled rather than remote.

A host that carries the two development packages, a Tauri CLI, and a release pipeline for Windows and
macOS can reopen this row with a new ADR. The Phase 10 acceptance check stays as written: an approval
notification through the OS keyring, and no remote content.

## Consequences

- Phase 10 ships without a desktop client. The browser tab is the only UI.
- Approvals, notifications, and tray state have no native form in this version. A person who needs
  notice of an approval keeps the page open.
- The workspace gains no dependency. The hub build has no desktop target, and `Cargo.lock` stays free of
  webview crates.
- The `.dmg` note in §7 stays intent. It waited for the same app, and that app is now out of scope
  rather than deferred.
- Phase 11 (mobile) depends on Phase 10 and consumes nothing from the desktop app, so this decision does
  not change it.
- Issue #12 closes, and the desktop row leaves issue #36, which keeps the macOS `.pkg` item.

## Alternatives considered

- **Keep the row deferred.** Rejected: "deferred" claims a later version will build it, and no host here
  can. A decision states the state as it is.
- **Commit a scaffold that nobody launched.** Rejected: this is the artefact the deferral existed to
  prevent. It gives the gate no evidence, and it adds a dependency tree that no test exercises.
- **Install the development packages on this host and build.** Rejected: the working rules forbid
  system-wide installs, and a build on a host that no release pipeline uses proves nothing about
  Windows or macOS.
- **Wrap the hub URL in a window.** Rejected: it contradicts the gate's "no remote content" rule, and it
  adds a second place that holds a session token.
- **Use the web UI on every OS, as FreeBSD already does.** Accepted as the effect of the decision: this
  is what the version ships.

## References

- Plan [§10](../plan/implementation-plan.md) and Phase 10 in [phases.md](../plan/phases.md)
- [ADR 0015](0015-desktop-container.md), which decides the desktop container and not this
- Issues #12 and #36
