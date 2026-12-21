-- Persisted run events for trace replay.
--
-- The live trace is a bounded in-memory ring; this table keeps every event a run emitted so a
-- finished run can be replayed after the ring moves on or the hub restarts. `event_id` is the
-- process-local event id the live feed used; row `id` is the durable ordering key. `text` carries
-- the bounded, redacted content delta of a `model.delta` event and is empty for every other kind.
-- Tool results and secrets are never written here.
CREATE TABLE run_events (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id  INTEGER NOT NULL,
    run_id    TEXT NOT NULL,
    kind      TEXT NOT NULL,
    ts        INTEGER NOT NULL,
    actor     TEXT NOT NULL,
    tool      TEXT NOT NULL DEFAULT '',
    action    TEXT NOT NULL DEFAULT '',
    decision  TEXT NOT NULL DEFAULT '',
    risk      TEXT NOT NULL DEFAULT '',
    state     TEXT NOT NULL DEFAULT '',
    text      TEXT NOT NULL DEFAULT ''
);

CREATE INDEX run_events_run ON run_events (run_id, id);
CREATE INDEX run_events_event ON run_events (run_id, event_id);
