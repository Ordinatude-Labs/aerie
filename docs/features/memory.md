# Memory

Status: built, except peer sync. Memory is a Phase 7 package; [ADR 0047](../decisions/0047-phase-7-is-resumed.md)
resumed the track after [ADR 0028](../decisions/0028-phase-7-track-dropped.md) dropped it.

An entry is a short claim with a kind, a scope, a source, an author, a confidence, an optional
expiry, and a pin. `crates/store/src/memory.rs` validates it in code and redacts before storage; the
three tools are `remember` (R1, through the gate), `recall` (R0, citing every line), and `forget`
(R1). Embeddings are built: `aerie-hub memory embed|search|semantic|reembed`, with the word search
as the fallback and vectors from another model never compared.

The window surface is **Settings → Work → Memory**: the live entries with their kind, scope,
citation, confidence, pin, and expiry; a search; a form that remembers a new entry; and Pin, Unpin,
Forget, and an edit field. It reads and changes through `GET`/`POST /window/memory`, which is
window only (ADR 0069) and sends the scope key back with every change because the scope is part of an
entry's identity. Forgetting hides the entry from every read and prompt and keeps the row for the
audit.

Peer sync is built on the rule of [ADR 0051](../decisions/0051-a-shared-memory-entry-travels-to-a-paired-hub.md):
a person marks an entry shared (`aerie-hub memory publish`, or Share in the window), only
`workspace` and `squad` entries may be shared, and `aerie-hub memory sync <peer> --scope-key …`
pushes the shared live entries once over the signed channel. The receiving hub imports each entry
with the sender's fingerprint as its origin, and a unique origin pair makes a second delivery a
no-op. There is no pull: a peer cannot ask for what was not pushed, an imported entry is never
shared onward, and unsharing stops the next push without retracting a copy already delivered.

The window shows whether an entry is shared and whether it came from a peer, and toggles sharing
only on an entry written here.

Parent: [docs/README.md](../README.md).

## Design source

- [7.35 Long-term memory](../plan/implementation-plan.md#735-long-term-memory)

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
