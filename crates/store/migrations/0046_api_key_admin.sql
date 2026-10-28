-- A key that may read the admin surface.
--
-- Reading is a separate role from asking for completions: the admin routes name
-- machines, jobs, and audit rows, and a key issued for a chat client should not see the
-- fleet. The flag is set only by `apikey new --admin`.
ALTER TABLE api_keys ADD COLUMN admin INTEGER NOT NULL DEFAULT 0;
