-- Why a job ended as it did, when the machine said so.
--
-- A refused job and a failed job used to look the same at the hub: the agent sent
-- an exit with no code and no reason, so the operator saw "failed" and nothing
-- else. The reason is short, single line, and holds no secret.
ALTER TABLE jobs ADD COLUMN failure_reason TEXT;
