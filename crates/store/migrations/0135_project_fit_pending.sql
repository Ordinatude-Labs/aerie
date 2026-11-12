-- A project-fit decision can wait for a person instead of being made immediately.
--
-- `state` is `pending` while the request is parked and `decided` once it is answered or has expired.
-- `switched_to` names the project a switch chose, so the parked request can re-resolve without a
-- second lookup and the record says where it went.
ALTER TABLE project_fit_decisions ADD COLUMN state TEXT NOT NULL DEFAULT 'decided';
ALTER TABLE project_fit_decisions ADD COLUMN expires_at INTEGER;
ALTER TABLE project_fit_decisions ADD COLUMN switched_to TEXT;
