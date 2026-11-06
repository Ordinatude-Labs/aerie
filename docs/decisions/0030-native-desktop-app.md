# 0030: The desktop application is in scope, and it is native Rust without a webview

Status: accepted. Supersedes [ADR 0024](0024-desktop-app-out-of-scope.md).

Parent: [docs/README.md](../README.md).

## Context

[ADR 0024](0024-desktop-app-out-of-scope.md) recorded that "no host in this workspace can build" a
desktop app, and it was wrong. The checks behind it were real, and they measured one thing: the
GNOME and WebKit development packages. `pkg-config --exists gtk+-3.0` and `--exists webkit2gtk-4.1`
both fail, and a header probe stops at `gtk/gtk.h`. What the record did not consider is that a
desktop application does not need GTK or WebKit. It needs a window, and this host has one.

Checked on 2026-11-06:

```
$ pkg-config --modversion x11 xcb            -> 1.8.7, 1.15
$ pkg-config --modversion fontconfig freetype2 -> 2.15.0, 26.1.20
$ echo $DISPLAY                              -> :0   (X.Org 21.1.11, /dev/dri has two cards)
$ cargo add winit && cargo build             -> Finished in 59 s
$ cargo add slint --features backend-winit,renderer-software && cargo build
                                             -> Finished in 3 m 50 s
$ ./target/debug/slint-probe                 -> window opens; xwininfo lists it 1200x800
```

So the premise was false in the part that mattered. It also exposed a second mistake: the row said
"Tauri 2", as though Tauri were the only way to make a desktop application, and the six lines of
that sentence were inherited by everyone who read the row afterwards, including the record that
closed it.

The owner's requirement is wider than one binary:

- the product must work like a multi-machine assistant suite — the thing a person installs and uses,
  not a service they administer;
- it must be **more** private and more secure, not less;
- a person must not run command-line steps to set it up;
- there must be a client for Windows, Linux (`.deb`, `.rpm`, AppImage), Android, and iPhone.

## Decision

**The desktop application is in scope, and it is a native Rust application with no webview.** It is
the primary way a person uses Aerie.

**The toolkit is Slint with the software renderer** (`backend-winit`, `renderer-software`). Two
reasons, both measured: it builds here without GL, EGL, GTK, or WebKit, all of which this host lacks;
and the same UI source targets Linux, Windows, Android, and iOS, which is what makes one interface
for five platforms possible instead of five interfaces.

**The hub runs inside the application.** A person installs one program, opens it, and it starts its
own hub on loopback with its own data directory. There is no separate service to start and no
command to run. The application reaches the hub through the same HTTP API a remote client uses, so
the embedded hub is not a privileged back door: it is the same surface, on `127.0.0.1`, with the
same key and the same audit rows. An operator who wants a fleet on a server still installs the hub
alone; the two modes differ in packaging, not in what the hub does.

**A person sets the product up in the application.** The first window creates the owner, chooses a
data directory, and takes the model provider's endpoint and key. The commands remain, because an
operator with a fleet needs them and a script needs them; they stop being the only way in.

**The web UI stays, as the remote and browser client.** It is built, tested, and served by the hub,
and it is how someone reaches a hub from a machine where the application is not installed. It is no
longer the primary surface, and no decision may assume it is the only one.

## Consequences

- **One interface, five builds.** `crates/desktop` holds the Slint sources and the Rust glue;
  packaging for each platform is a row of its own, and a platform whose artefact cannot be built and
  run on this host is recorded as unverified rather than claimed.
- **No webview, so no browser engine in the trust boundary.** The application parses the hub's JSON
  and draws its own widgets. A malicious reply cannot script the client the way a page can, which is
  the security argument for this shape rather than a preference.
- **The application holds one credential**: an API key it creates for itself on first run, stored in
  the platform keystore when that is available and in a `0600` file under the data directory when it
  is not. Which of the two was used is on the Security surface, because a person is entitled to know
  where their key is.
- **The embedded hub is a loopback server.** Its port is chosen at start and written to the data
  directory; it binds `127.0.0.1` only and refuses a remote bind without TLS, as the standalone hub
  already does.
- **Phase 10's desktop gate changes meaning.** It required a bundled UI with no remote content,
  keyring storage, notifications, and a tray. The bundled-UI requirement is now met by construction,
  because there is no UI to bundle: the application draws its own. The tray, the notifications, and
  the keyring become rows, each built or refused by name.
- **ADR 0024 stays in the record** with its status set to `superseded by ADR 0030`. A decision that
  was reached on a false premise should keep the mistake visible; rewriting it would hide how a row
  that says "no host can build this" stops anyone from checking.
- **The mobile track's decision (ADR 0029) is reopened** for the same reason: it lost the option of a
  shared UI, and this record restores it. Whether the artefacts can be built and run from this host
  is a separate question with its own answer, and no mobile build is claimed until it is executed.

## Alternatives considered

- **Tauri, as the original row said.** Rejected: it needs WebKitGTK and GTK, which this host does not
  have and this project does not install system-wide. It would also put a browser engine inside the
  trust boundary to render UI this project ships itself.
- **The web UI in a native window.** Rejected as the primary surface: it is a browser, the page holds
  the key in memory for the tab's life, and it needs the hub reachable from the client. It stays as
  the remote client.
- **egui with `softbuffer`.** Viable and rejected narrowly: Slint's declarative sources target
  Android and iOS as well as desktop, and rewriting five surfaces for mobile later is the cost this
  avoids.
- **Keep the row out of scope.** Rejected: the owner asked for a desktop product, and the evidence
  that closed the row was wrong.

## References

- [ADR 0024](0024-desktop-app-out-of-scope.md), superseded, and [ADR 0029](0029-mobile-track-dropped.md),
  reopened by this record
- [ADR 0015](0015-desktop-container.md), which is the remote desktop *container* and not this
- Plan §10, and the desktop rows in [phases.md](../plan/phases.md)
- `crates/desktop/`, and `aerie_hub::embedded` for the in-process hub
