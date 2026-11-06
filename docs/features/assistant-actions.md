# Assistant actions

Status: draft.

The assistant can draft email, create calendar events, and prepare reservations. Email is draft-first. A booking needs an R3 approval and a checkout by the owner.

Parent: [docs/README.md](../README.md).

## Design source

- [7.32 Assistant actions: email, calendar, scheduling, and reservations](../plan/implementation-plan.md#732-assistant-actions-email-calendar-scheduling-and-reservations)

## Reservations

The assistant prepares a quote, and it cannot complete a payment. A reservation
is the record of that handover.

1. A calendar hold covers the slot. The hold is the deadline: it lasts 15
   minutes and stops blocking the slot without a person.
2. `aerie-hub reservation open` records the slot, the person, the merchant, the
   item, the total, the currency, and the vendor page. The state is `held`.
3. The person opens a desktop session and buys on the vendor page. `desktop
   open` records the session. `aerie-hub reservation session` links the session
   to the reservation, and the state becomes `checkout`.
4. `aerie-hub reservation confirm` records that the person finished the
   checkout. The state becomes `confirmed`, and the row names the account and
   the time.
5. If the hold passes first, `aerie-hub reservation expire` marks the
   reservation `expired`. A confirmation that arrives after the deadline also
   records the expiry.

`confirmed` does not mean that the hub saw a payment. It means that a named
account said the purchase finished, before the hold expired, in a desktop
session that the reservation names. The hub stores no card number, no session
cookie, and no page content.

Not built: the R3 approval and step-up authentication before a booking, a check
for a price or terms change at checkout, a limit on the purchase amount, and a
receipt artifact.

## Open items

- This document is a stub. Fill it from the design source at the phase gate that
  implements the area.
- The R3 approval and the quotation checks are decisions that the plan leaves
  open for this area.
