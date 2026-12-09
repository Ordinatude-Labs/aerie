-- The model the parent conversation used, when it delegated this subtask.
--
-- A subtask that fails its output schema may be retried once on the model the conversation was
-- already using. The parent's model is read from the request that started the subtask and kept here
-- so the retry can name it after the turn has ended. Empty means the parent recorded no model, and
-- the subtask fails as it always did.
ALTER TABLE subtasks ADD COLUMN parent_model TEXT NOT NULL DEFAULT '';
