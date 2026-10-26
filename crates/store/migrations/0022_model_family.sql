-- The model family of every model that the hub knows.
--
-- A family is a coarse identity of a model line. Two models of the same
-- family share their training and their blind spots, so a reviewer from the
-- same family as the worker is not independent.
--
-- One row exists per model, so a missing row never means "no family" by
-- accident. A model with no known family is stored with `family = 'unknown'`
-- and `source = 'unknown'`.
--
-- `source` is one value from a closed set. `provider_metadata` holds a family
-- that the provider reported, and `owner_override` holds a family that the
-- owner declared. An owner override wins over provider metadata.

CREATE TABLE model_family (
    model      TEXT PRIMARY KEY,
    family     TEXT NOT NULL,
    source     TEXT NOT NULL CHECK (source IN (
                   'provider_metadata', 'owner_override', 'unknown'
               )),
    created_at INTEGER NOT NULL
) STRICT;
