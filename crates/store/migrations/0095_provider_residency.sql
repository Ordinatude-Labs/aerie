-- Where a provider's calls are processed, and on what terms.
--
-- Routing had one input besides price: whether the grant admits the model. A provider's processing
-- terms were not a column anywhere, so "send this to a model in the EU, and to nobody who trains on
-- it" was a sentence in a policy document and not a filter the router could apply.
--
-- One row per provider, and the row is the whole statement. `region` is the provider's own label
-- for where it processes: `eu`, `us`, `local` are the values this build reads, and any other label
-- is stored and compared as a string, because a region taxonomy is a policy decision and not a
-- schema one. `no_training` is a claim the provider makes, recorded as a boolean so a requirement
-- can be checked rather than remembered. `retention_hint` is the provider's retention statement in
-- its own words: it is displayed and never parsed.
--
-- A provider with no row has no statement, which is not the same as a good one: a requirement
-- excludes it, and the refusal says the provider has no residency record rather than pretending it
-- failed a check nobody made.
CREATE TABLE provider_residency (
    provider_id    TEXT PRIMARY KEY,
    region         TEXT NOT NULL,
    no_training    INTEGER NOT NULL DEFAULT 0,
    retention_hint TEXT,
    source         TEXT,
    updated_at     BIGINT NOT NULL
);

CREATE INDEX provider_residency_region ON provider_residency (region);
