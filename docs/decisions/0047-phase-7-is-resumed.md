# 0047: The Phase 7 track is resumed

Status: accepted.

Supersedes: [ADR 0028](0028-phase-7-track-dropped.md), in part — the Phase 7 track is no
longer dropped.

Parent: [docs/README.md](../README.md).

## Context

[ADR 0028](0028-phase-7-track-dropped.md) dropped the optional Phase 7 track for this
version. It had a good reason at the time: nine of the track's fourteen packages did not exist at all,
and a row that waits for a window is a decision nobody wrote down. So the record said the track was
dropped, not deferred, and that no later version was promised.

Two things have changed since.

**The work started arriving through other doors.** The tools line built long-term memory (§7.49.271) and
a mailbox every bot can send to (§7.49.272) — a Phase 7 package each — because the assistant could not
be useful without them. So the sentence in ADR 0028 that "a user does not get ... memory with citations"
was already false, and a record that stays false is worse than no record.

**The owner asked for the track.** On 2026-11-09 the owner typed, in the session this record comes from:
*"Let's finish #48 and start Phase 7"*. That is an instruction, not an inference, and it is the owner's
to give: he is the person this product is for.

## Decision

**The Phase 7 track is resumed.** It is scheduled work again, in the order §7.15 lays out, with the
slices taken one at a time and each one proved before the next.

1. **The usage profile and the bots it creates** (issue [#63](https://github.com/Ordinatude-Labs/aerie/issues/63)).
   The wizard's one question — "How do you work?" — and the four answers, with the cap, the toggles, and
   the rule that a profile is a template and never a lock.
2. **The task board** (issue [#64](https://github.com/Ordinatude-Labs/aerie/issues/64)). A task a bot can
   claim, work, and leave a result for; reassignment before a squad collapses.
3. **Routines**, then the **shared workspace**, then **lab topology and exclusive locks**, then
   **connectors and the integrator role**, then **standing rules and domain packs**.

**What does not come back with it.** ADR 0028's four refusals stay refused, because nothing about them has
changed:

- no squad page for a solo user: squads stay optional, and the default product is still one bot with
  tools, one conversation, and one task at a time;
- no second way to write a bot row: a profile copies definitions through the same store calls a person's
  "new bot" uses;
- nothing about the container, the gate, or the risk classes changes. A squad is more bots, not more
  permission — every bot gets its own box, its own workspace, and the same cards;
- the mobile track stays dropped (ADR 0031), and Phase 12's release conditions do not wait on Phase 7.

**Squads are not a permission model.** That is the sentence worth keeping from ADR 0028: a squad is
coordination between bots that each answer to the same person. A role never grants a capability, and no
code path may read a role when it decides what a tool may do.

## Consequences

- The Phase 7 status table in [phases.md](../plan/phases.md) stops saying the track is dropped, and names
  the order above.
- [ADR 0028](0028-phase-7-track-dropped.md) keeps its text and gains a superseded note;
  a decision record is a record of what was decided, not a document that changes its mind quietly.
- Phase 12's release conditions are unchanged: Phase 7 is still not a gate, so a slip in it delays
  nothing that ships.
- The two packages ADR 0028 delivered (the secret lease broker and the secret providers) stay where their
  own phases put them, and this record does not move them.
- The window grows surfaces it did not have — a board, routines, a workspace — and each of them is bound
  by the profile's toggles: turning one off hides it and deletes nothing.
