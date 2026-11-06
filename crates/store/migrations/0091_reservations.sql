-- A reservation is a slot that a person is buying, with the checkout given to them.
--
-- The assistant can prepare the quote and fill the vendor form, and it cannot
-- complete a payment. So the record of a reservation has to say where the
-- assistant stopped and where a person took over.
--
-- `hold_id` is the short hold that the slot came from, and it is UNIQUE because
-- one hold backs at most one reservation. The reservation takes its deadline
-- from that hold: `expires_at` is not copied here and there is no second timer.
-- `starts_at`, `ends_at`, and `zone` are copied because the slot is a fact of
-- the reservation even after the hold is released.
--
-- `state` walks `held` (the hold is live, no person has started), `checkout`
-- (a desktop session is linked and the person is buying), then `confirmed`,
-- `cancelled`, or `expired`. Only a person moves a reservation to `confirmed`,
-- and the schema records which account did it and when. The hub never sees a
-- payment, so `confirmed` means that a named person said the purchase finished
-- in a session the hub recorded. It is not a receipt.
--
-- No column holds a payment method, a card number, a session cookie, or page
-- content. `confirmation` is the vendor reference that the person typed, which
-- is the one string the hub needs to match a reservation to a receipt.
--
-- `reservation_session` links a reservation to the desktop sessions that the
-- person used. The session rows already hold the start and the end, so this
-- table adds no copy of them.
CREATE TABLE reservation (
    id           TEXT PRIMARY KEY,
    calendar     TEXT NOT NULL,
    hold_id      TEXT NOT NULL UNIQUE REFERENCES calendar_hold (id),
    person       TEXT NOT NULL,
    merchant     TEXT NOT NULL,
    item         TEXT NOT NULL,
    total_minor  INTEGER NOT NULL CHECK (total_minor >= 0),
    currency     TEXT NOT NULL,
    vendor_url   TEXT NOT NULL,
    starts_at    INTEGER NOT NULL,
    ends_at      INTEGER NOT NULL,
    zone         TEXT NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('held', 'checkout', 'confirmed', 'expired', 'cancelled')),
    confirmation TEXT NOT NULL DEFAULT '',
    confirmed_by TEXT NOT NULL DEFAULT '',
    confirmed_at INTEGER,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    CHECK (ends_at > starts_at),
    CHECK (state <> 'confirmed' OR (confirmed_at IS NOT NULL AND confirmed_by <> '')),
    CHECK (state = 'confirmed' OR confirmed_at IS NULL)
) STRICT;

CREATE INDEX reservation_state ON reservation (state, created_at);

CREATE TABLE reservation_session (
    reservation_id TEXT NOT NULL REFERENCES reservation (id),
    session_id     TEXT NOT NULL UNIQUE REFERENCES desktop_sessions (id),
    at             INTEGER NOT NULL,
    PRIMARY KEY (reservation_id, session_id)
) STRICT;

CREATE INDEX reservation_session_at ON reservation_session (reservation_id, at);
