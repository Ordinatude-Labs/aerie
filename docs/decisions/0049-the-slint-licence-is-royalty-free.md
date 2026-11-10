# 0049: The Slint licence this tree relies on is the Royalty-free 2.0 licence

Status: accepted.

Parent: [docs/README.md](../README.md).

## Context

`cargo deny check` was failing every licence check in this tree, and had been for as long as the
desktop window has used Slint. Twelve Slint crates declare:

```
GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0
```

That is a **choice**, and a choice is a decision the project has to make and record. cargo-deny
cannot make it: an expression with `LicenseRef-` in it is refused until the tree says, in
`deny.toml`, which branch it is taking and where the text of that branch is.

Until now no branch was recorded, so the licence half of the supply-chain policy failed. It failed
quietly on any machine where `cargo-deny` was installed outside the shell's `PATH`, because
`scripts/check.sh` asked `command -v cargo-deny` instead of asking `cargo deny`. That defect is
fixed in the same change and is recorded in the plan.

Three facts settled the choice:

1. **`GPL-3.0-only` is unusable for this product.** Aerie ships a closed-source desktop application
   to customers; linking GPL code into it would oblige us to publish it under the GPL. That branch is
   therefore refused, not allowed, and cargo-deny will now fail if a crate ever forces it.
2. **`LicenseRef-Slint-Software-3.0`** is the paid licence. It buys away the attribution below, and
   nothing in this tree currently justifies that purchase.
3. **`LicenseRef-Slint-Royalty-free-2.0`** is the branch for applications that are not themselves
   open source. It costs attribution, not money.

## Decision

Every Slint crate in the graph is clarified to `LicenseRef-Slint-Royalty-free-2.0` in `deny.toml`.
The text is not copied into this repository: `[[licenses.clarify]]` resolves `license-files` against
the crate's own directory, and each of the twelve crates ships
`LICENSES/LicenseRef-Slint-Royalty-free-2.0.md` itself, so the copy the policy points at is the copy
that arrived with the code.

Two obligations follow, and neither is satisfied by this ADR:

1. **Attribution.** The licence requires the application to credit Slint where a person can see it.
   The About panel must say the interface is built with Slint, with the wording the licence asks for.
   This is product work with an open owner; it is filed rather than assumed.
2. **Staying inside the grant.** The royalty-free branch is granted to applications, not to
   redistributing Slint as a library on its own. Aerie does not do that today; a change that shipped
   a Slint-based toolkit would need this decision reopened.

## Consequences

- `cargo deny check` reports `licenses ok`. The check is now run by `scripts/check.sh` on every
  machine, not skipped on the ones where `cargo-deny` sits outside `PATH`.
- **`GPL-3.0-only` is refused.** A future Slint version that dropped the royalty-free branch, or a
  new dependency that is GPL-only, fails the gate instead of shipping.
- **The attribution is a real, unmet obligation.** Nothing in the test suite can prove it; it is a
  UI requirement on the About panel.
- **The other missing licences were added at the same time**: Boost (Windows-only `clipboard-win` and
  `error-code`), ISC (`ring`, `rustls-webpki`, `untrusted`, `libloading`), CDLA-Permissive-2.0
  (`webpki-roots`) and IJG (`jpeg-encoder`). Each is permissive and none imposes a condition beyond
  keeping its notice.
