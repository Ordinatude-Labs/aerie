-- Whether a job runs in a container, and which image it asked for.
--
-- The agent owns the policy: it holds the runtime and the image allowlist, so
-- `container_image` is a request. An empty value with `container = 1` means "the
-- image this agent is configured with", which is what a caller who did not name
-- an image asked for.
ALTER TABLE jobs ADD COLUMN container INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN container_image TEXT;
