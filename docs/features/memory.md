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
loopback only and sends the scope key back with every change because the scope is part of an
entry's identity. Forgetting hides the entry from every read and prompt and keeps the row for the
audit.

Peer sync is the remaining half.

Parent: [docs/README.md](../README.md).

## Design source

- [7.35 Long-term memory](../plan/implementation-plan.md#735-long-term-memory)

## Open items

- This document is a stub. Fill it from the design source at the phase gate that implements the area.
