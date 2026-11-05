-- A deadline per peer.
--
-- §7.49.151 gave every peer one deadline at fifteen minutes and named this as the next step: a
-- peer in the same rack and a peer across an ocean are not the same wait, and holding both to one
-- clock means either the slow one is reported while it is working or the quick one is left silent
-- for a quarter of an hour when it stops answering.
--
-- The default is the value the single deadline had, so a peer paired before this migration behaves
-- exactly as it did.
ALTER TABLE peer_hubs ADD COLUMN deadline_secs INTEGER NOT NULL DEFAULT 900;
