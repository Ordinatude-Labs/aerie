-- A routine run has its own conversation, so the prompt, the answer, and the cost can be read
-- together after the fact. The column is nullable because a run whose conversation could not be
-- created is still a run: the record is the authority and the conversation is the readable copy.
ALTER TABLE routine_runs ADD COLUMN conversation_id TEXT;
