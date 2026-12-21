-- The sender and mailbox thread a stored conversation turn belongs to.
--
-- A transcript row used to know only its role and content, so every assistant turn appeared under
-- one name and could not link back to a mailbox exchange. `sender` records the bot that answered;
-- `thread_id` records the mailbox thread the turn belongs to when one exists. An older row keeps
-- an empty value for both rather than inventing an identity or a thread.
ALTER TABLE messages ADD COLUMN sender TEXT NOT NULL DEFAULT '';
ALTER TABLE messages ADD COLUMN thread_id TEXT NOT NULL DEFAULT '';
