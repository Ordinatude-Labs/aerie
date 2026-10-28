-- A trigger that polls a JSON endpoint with a cursor.
--
-- `poll_url` is the endpoint, `poll_interval_secs` how often, `poll_cursor_path` the
-- dotted key in the response that holds the new cursor, and `poll_cursor_header` the
-- request header that carries the current one. `poll_cursor` stores the last value the
-- hub saw, so a restart resumes where it stopped instead of replaying.
ALTER TABLE triggers ADD COLUMN poll_url TEXT;
ALTER TABLE triggers ADD COLUMN poll_interval_secs INTEGER;
ALTER TABLE triggers ADD COLUMN poll_cursor_path TEXT;
ALTER TABLE triggers ADD COLUMN poll_cursor_header TEXT;
ALTER TABLE triggers ADD COLUMN poll_cursor TEXT;
ALTER TABLE triggers ADD COLUMN poll_next_at INTEGER;
