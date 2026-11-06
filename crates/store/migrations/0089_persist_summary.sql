-- The bounded change summary that an approver reads beside the hash.
--
-- ADR 0018 approves a persistence change by the SHA-256 of the live content, and an approver
-- who sees only a hash cannot tell a comment from a key. Sending the content is an exposure
-- decision nobody has taken, so the agent sends a summary instead: added and removed line
-- counts, the class of each changed line, and the size of each side.
--
-- The summary holds no line of any file. It is stored as JSON because its shape is one value
-- (`aerie_core::persist::Summary`) with one writer and one reader, and a NULL column means the
-- report carried none, which is what an agent older than protocol 2.4 sends.

ALTER TABLE persist_pending ADD COLUMN summary TEXT;
