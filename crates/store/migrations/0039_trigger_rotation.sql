-- Rotating a webhook secret without breaking the URL, and a per-trigger throttle.
--
-- The secret is derived from the master key and `id:secret_version`, so a rotation
-- increments the version and the old secret stops working at once. The identifier,
-- and therefore the URL, does not move.
--
-- `per_minute` is the number of accepted events a trigger allows in a rolling
-- minute. Zero turns the throttle off. A webhook is the one surface a stranger can
-- reach, so it has a limit of its own rather than relying on the API key limiter.
ALTER TABLE triggers ADD COLUMN secret_version INTEGER NOT NULL DEFAULT 1;
ALTER TABLE triggers ADD COLUMN per_minute INTEGER NOT NULL DEFAULT 60;
CREATE INDEX trigger_events_recent ON trigger_events (trigger_id, seen_at);
