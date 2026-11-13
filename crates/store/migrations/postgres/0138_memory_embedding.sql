-- A vector for an entry, so a search can mean the same thing in different words.
--
-- The vector is stored beside the entry rather than in a second table: one entry has at most one
-- embedding, and a row without one is an entry the backfill has not reached. `embedding_model` is
-- part of the record because a vector is only comparable with another from the same model.
ALTER TABLE memory ADD COLUMN embedding_json TEXT NOT NULL DEFAULT '';
ALTER TABLE memory ADD COLUMN embedding_model TEXT NOT NULL DEFAULT '';
