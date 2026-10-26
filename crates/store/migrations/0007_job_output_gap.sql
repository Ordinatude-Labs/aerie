-- Output completeness.
--
-- The agent numbers every chunk of a job on one counter, and the hub stores the
-- number. A stored chunk with a missing predecessor means bytes were lost
-- between the agent and the hub. A job whose output is incomplete must not be
-- reported as a clean run.

ALTER TABLE jobs ADD COLUMN output_gap INTEGER NOT NULL DEFAULT 0;
