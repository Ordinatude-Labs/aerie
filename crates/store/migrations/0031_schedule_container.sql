-- Whether a schedule asks for a container, and which image it names.
--
-- A schedule creates a task, and the task payload carries this request the same
-- way a task typed at the command line does. The agent still decides: an image
-- its allowlist does not name refuses the run, and the schedule records why.
ALTER TABLE schedules ADD COLUMN container INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN container_image TEXT;
