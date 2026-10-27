-- The remote identifier of an event, so an import can skip one it already holds.
--
-- A calendar server names every event with a UID that does not change when the
-- event is renamed or moved. An import that matches on the summary and the
-- times therefore imports a renamed event a second time, and the owner sees it
-- twice with no way to tell which one is real.
--
-- The column is null for an event that this hub created, because an event that
-- never came from a server has no remote identifier. A unique index over
-- (calendar, uid) where the uid is not null makes the skip exact and keeps two
-- rows from claiming one remote event.

ALTER TABLE calendar_event ADD COLUMN uid TEXT;

CREATE UNIQUE INDEX calendar_event_uid ON calendar_event (calendar, uid)
    WHERE uid IS NOT NULL;
