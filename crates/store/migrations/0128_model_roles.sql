-- Which model answers which kind of work: the planner, the worker, and the utility calls.
--
-- A role is a stored choice, not a permission. Routing still asks the grant, the residency
-- requirement, and the budget; a role only says which model the installation prefers for that work.
-- The pair is a provider name and a model, because a name is what a person typed and what the
-- provider table is keyed by for this installation.
CREATE TABLE model_roles (
    role       TEXT PRIMARY KEY CHECK (role IN ('planner', 'worker', 'utility')),
    provider   TEXT NOT NULL,
    model      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
