-- The shape a subtask's answer must have, when it declares one.
--
-- A subtask that says it extracts a JSON object states the object it expects; the runner parses the
-- answer and refuses a mismatch with a sentence rather than handing the parent text it cannot use.
-- Empty is an answer that is free text.
ALTER TABLE subtasks ADD COLUMN output_schema TEXT NOT NULL DEFAULT '';
