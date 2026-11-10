-- The baselines a machine replaced, as the hub heard them.
--
-- Approving a persistence change makes the live content the new baseline and replaces the copy,
-- so before this table the hub could approve a change and never undo it: there was no previous
-- content to name. The agent now keeps each replaced baseline as a copy beside its own baseline
-- and reports the hash, the time, and the approval that replaced it; this table is the hub's
-- index of that history, so an owner can choose a version to roll back to and the route can show
-- what exists.
--
-- # No content, and this is the decision rather than an omission
--
-- The copies stay on the machine. ADR 0035 decided that a protected file's content is read where
-- the file is and never travels, and its note of 2026-11-10 answers the other direction: the old
-- content lives beside the file, in the agent's `persist-history/` directory, mode 0600. A column
-- here would make the hub, its backups, and everything that reads the audit chain a second home
-- for an `authorized_keys` or an `sshd_config`, which is the accumulation the guard exists to
-- prevent.
--
-- # The report is a snapshot
--
-- A machine's report replaces its rows, so retention on the machine (which drops the oldest
-- versions past `persist.history_keep` and never the newest previous copy) is what the hub shows.
-- A version that the machine no longer holds has no row, and a rollback that named it would be
-- refused by the agent that has the copy.
CREATE TABLE persist_versions (
    machine_id TEXT NOT NULL,
    path TEXT NOT NULL,
    version_hash TEXT NOT NULL,
    replaced_at INTEGER NOT NULL,
    replaced_by TEXT NOT NULL,
    PRIMARY KEY (machine_id, path, version_hash)
) STRICT;
