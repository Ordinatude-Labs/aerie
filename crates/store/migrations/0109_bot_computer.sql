-- A bot's computer: the container it wakes up to work in.
--
-- ADR 0045 made a bot's work happen in its own container. This is that container's **lifecycle**:
-- a bot has a computer that is asleep until somebody spools it up, awake while it runs, and asleep
-- again when it is stopped. The window shows which of the three it is, because "the bot's computer is
-- asleep" is the answer to half of "why did nothing happen".
--
-- The workspace directory is what survives a stop; the container is disposable and its contents are
-- not the work (ADR 0045). What is stored here is therefore the image, the state, the container's
-- identifier while it is awake, and when it woke — not a filesystem.
--
-- `state` is one of:
--
--   * `asleep` — no container is running; starting one is the next action.
--   * `starting` — a start has been asked for and has not answered yet.
--   * `awake` — a container is running and a tool call can exec into it.
--   * `stopped` — it was stopped rather than never started; the same next action, said differently.
ALTER TABLE bots ADD COLUMN image TEXT NOT NULL DEFAULT '';
ALTER TABLE bots ADD COLUMN computer_state TEXT NOT NULL DEFAULT 'asleep';
ALTER TABLE bots ADD COLUMN container_id TEXT NOT NULL DEFAULT '';
ALTER TABLE bots ADD COLUMN computer_started_at INTEGER;
