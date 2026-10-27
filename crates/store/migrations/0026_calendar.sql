-- Calendar events, short-lived holds, and slot proposals.
--
-- Every row holds an instant and a zone label. The zone is stored as a short
-- label and shown as it was written. No read converts it, because this schema
-- has no time zone database and a guessed conversion is worse than a label.
--
-- `calendar_event` is the record of an event. The table rejects DELETE, so an
-- event keeps its history. `attendees_json` holds the attendee addresses as a
-- JSON array. `series_id` names a recurring series and is null for a single
-- event. `external` is 1 when at least one attendee is outside the owner's
-- domain.
--
-- `calendar_hold` blocks a slot for a short time. `expires_at` is the end of
-- the hold and not the end of the slot: a hold with `released_at` null and an
-- `expires_at` in the past no longer blocks anything. The expiry is a column
-- and not a convention, so a reader can see when the hold stops.
--
-- `calendar_proposal` is a snapshot of free slots. `request_json` holds the
-- request that produced the slots, and `slots_json` holds the list. A proposal
-- is not a reservation: a later event can take a slot, and the hold call
-- checks again. `chosen_hold` names the hold that the owner took, if any.

CREATE TABLE calendar_event (
    id             TEXT PRIMARY KEY,
    calendar       TEXT NOT NULL,
    title          TEXT NOT NULL,
    starts_at      INTEGER NOT NULL,
    ends_at        INTEGER NOT NULL,
    zone           TEXT NOT NULL,
    attendees_json TEXT NOT NULL,
    created_by     TEXT NOT NULL,
    external       INTEGER NOT NULL CHECK (external IN (0, 1)),
    series_id      TEXT,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    CHECK (ends_at > starts_at)
) STRICT;

CREATE INDEX calendar_event_window ON calendar_event (calendar, starts_at);

CREATE TABLE calendar_hold (
    id          TEXT PRIMARY KEY,
    calendar    TEXT NOT NULL,
    starts_at   INTEGER NOT NULL,
    ends_at     INTEGER NOT NULL,
    zone        TEXT NOT NULL,
    expires_at  INTEGER NOT NULL,
    released_at INTEGER,
    reason      TEXT NOT NULL,
    CHECK (ends_at > starts_at)
) STRICT;

CREATE TABLE calendar_proposal (
    id           TEXT PRIMARY KEY,
    request_json TEXT NOT NULL,
    slots_json   TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    chosen_hold  TEXT
) STRICT;

CREATE TRIGGER calendar_event_no_delete
BEFORE DELETE ON calendar_event
BEGIN
    SELECT RAISE(ABORT, 'calendar events keep their history');
END;
