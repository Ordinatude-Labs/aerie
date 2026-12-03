# 0058: The native Slint desktop is the primary client, and the Vue app is a labelled preview

Status: accepted. The Vue page's visible preview label is not yet drawn; the status says so rather
than implying the label exists.

Parent: [docs/README.md](../README.md).

## Context

ADR 0030 made the desktop application a native Rust window with no webview, and said the web UI
"stays, as the remote and browser client … no longer the primary surface." The build has since
drifted into a second assumption: when a Phase 7 surface arrives — squads, the board, the shared
workspace, the lab, connectors, packs — the work is done twice, once as a Slint panel and once as a
Vue page. The five Phase 7 web pages were added in §7.49.335 because the routes existed and the pages
did not.

Two clients are not the same as two equal clients. The Slint window owns the conversation, the bot
list, the context panels, the first-run wizard, and the desktop portal. It is what the product
installs. The Vue app is a page served by a hub, useful when a person is at a browser and the
application is not installed, and it holds the hub key in the tab for the tab's life. Treating it as
an equal client makes every surface a parity obligation and lets the less trusted client set the
product's shape.

## Decision

**The native Slint desktop is the primary client.** A surface is defined by the window: the window's
layout, interaction, and accessibility are the product, and a feature that exists only in the Vue app
is not shipped. `crates/desktop/ui/app.slint` and `crates/desktop/src/` are where the client is
specified.

**The Vue web app is a preview, not an equal client.** `ui/` remains a browser client for reaching a
hub from a machine without the application. It may lag the window, it may show fewer actions, and it
carries no promise of feature parity. The five Phase 7 pages keep it useful as a preview; they do not
make it a second product.

**The preview is labelled as one.** The page must say, where a person can see it, that this is a
preview and the desktop application is the client. The label is a sentence, not a colour or a
tooltip. Today the label is **not yet drawn** in `ui/src/App.vue`; this record is the decision it must
follow, and the missing label is a consequence to close rather than a silent exception.

**A new surface starts in the window.** A route may be added to the hub without a page, because a
command line and a route are legitimate surfaces. A Vue page is added after the window's surface
exists, and it is a preview of the same data, never the only place an action lives. A read-only page
is the normal shape; a page that writes does so through the same hub route and the same checks the
window uses.

**Neither client is a privilege boundary.** Both reach the hub over HTTP. The window's embedded hub
is loopback and the web page is remote or loopback with a key; neither gets a private route, and the
gate, the audit rows, and the risk classes are the hub's, not the client's.

## Consequences

- Feature work has one definition of done: the window. The Vue page follows or does not exist.
- The web app can be honest about being a preview instead of being judged as a complete client, and
  its gaps stop reading as product defects.
- A remote person still has a browser path to the hub, which is why the preview is kept rather than
  deleted.
- The label costs a line in the page and a test that it is present; until it is drawn, this record's
  status says it is not.
- The Phase 7 pages remain built and tested (`pnpm test`, `pnpm build`, `pnpm lint`); they are a
  preview that works, not an abandoned client.

## Alternatives considered

- **Delete the Vue app.** Rejected: a hub reached from a browser is a real use, and the pages already
  exist and are tested. A preview is cheaper to keep than a second product is to maintain.
- **Make the Vue app the primary client.** Rejected by ADR 0030 and re-rejected here: it puts a
  browser engine and a page-held key in the trust boundary, and it needs the hub reachable from the
  client.
- **Promise parity and build both.** Rejected: parity is two implementations of every surface, two
  accessibility stories, and two places for a write to diverge from the gate's checks.
- **Leave the web app unlabelled.** Rejected: an unlabelled second client reads as an equal one, and
  a person cannot tell which surface the product stands behind.

## References

- [ADR 0030: the desktop application is in scope, and it is native Rust without a webview](0030-native-desktop-app.md)
- [ADR 0049: the Slint licence this tree relies on is the Royalty-free 2.0 licence](0049-the-slint-licence-is-royalty-free.md)
- [§7.49.335 The five missing web pages](../plan/implementation-plan.md#749335-the-five-missing-web-pages)
- `crates/desktop/ui/app.slint`, `crates/desktop/src/`
- `ui/src/App.vue`, `ui/package.json`
- [architecture/ui.md](../architecture/ui.md), [operations/desktop-app.md](../operations/desktop-app.md)
- [README.md](../../README.md) ("Run the desktop application")
