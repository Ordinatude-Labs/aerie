-- Memory an installation shares with a paired hub (ADR 0051).
--
-- `shared` is set by a person, never by a tool: a claim a model wrote is not consent to copy it to
-- another installation. Only `workspace` and `squad` entries may set it.
--
-- An imported entry keeps who it came from: `origin_peer` is the sender's signing fingerprint and
-- `origin_id` is its entry identifier there. The unique index makes a second delivery of the same
-- message a no-op rather than a duplicate claim.
ALTER TABLE memory ADD COLUMN shared INTEGER NOT NULL DEFAULT 0 CHECK (shared IN (0, 1));
ALTER TABLE memory ADD COLUMN origin_peer TEXT NOT NULL DEFAULT '';
ALTER TABLE memory ADD COLUMN origin_id TEXT NOT NULL DEFAULT '';

CREATE UNIQUE INDEX memory_origin ON memory (origin_peer, origin_id)
    WHERE origin_peer <> '';
