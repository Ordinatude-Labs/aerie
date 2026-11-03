-- Model prices: what one call costs, so a cost cap can be a cap.
--
-- A grant carries `cost_cap_month_micros`, and until a price exists the charge has
-- passed zero for it, which makes the monthly cost cap a column nobody can reach.
-- This table is the missing input.
--
-- A price is per provider and per model, because one provider serves several models
-- at different prices and a single per-provider number would be wrong for all but
-- one of them. It is in millionths of a dollar per million tokens, as an integer:
-- the call path multiplies tokens by that and divides once, so the arithmetic is
-- exact and a rounding step never accumulates.
--
-- `discount_percent` is the same idea as `aerie_llm::Pricing`, kept as an integer
-- for the same reason. A provider with no row is unpriced, and an unpriced call is
-- recorded as unpriced rather than as free: the two are different facts and the
-- audit row distinguishes them.
--
-- A price is not a secret and is not sealed: it is a published number that an
-- operator copies from a price list, and hiding it would make a cap unauditable.

CREATE TABLE model_prices (
    provider_id             TEXT NOT NULL REFERENCES model_providers (id) ON DELETE CASCADE,
    model                   TEXT NOT NULL,
    input_micros_per_million  INTEGER NOT NULL CHECK (input_micros_per_million >= 0),
    output_micros_per_million INTEGER NOT NULL CHECK (output_micros_per_million >= 0),
    discount_percent        INTEGER NOT NULL DEFAULT 0
                            CHECK (discount_percent BETWEEN 0 AND 100),
    updated_at              INTEGER NOT NULL,
    PRIMARY KEY (provider_id, model)
);
