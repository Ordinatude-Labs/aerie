-- The reasoning levels one model supports on one provider, so a caller clamps a level before it
-- sends it instead of letting the provider refuse the whole request. A row is per model per
-- provider. `levels_json` is ordered, cheapest first, and `tool_levels_json` narrows the set when
-- the call offers function tools. `source` says where the row came from: `discovered` from the
-- provider's own model list, `operator` from a person overriding it. The unique key is the lookup:
-- one row decides one model on one provider.
CREATE TABLE provider_model_reasoning (
    id               TEXT PRIMARY KEY,
    provider_id      TEXT NOT NULL REFERENCES model_providers (id) ON DELETE CASCADE,
    model            TEXT NOT NULL,
    levels_json      TEXT NOT NULL,
    default_level    TEXT NOT NULL,
    mandatory        INTEGER NOT NULL DEFAULT 0,
    tool_levels_json TEXT,
    source           TEXT NOT NULL CHECK (source IN ('discovered', 'operator')),
    updated_at       INTEGER NOT NULL,
    UNIQUE (provider_id, model)
);
