-- What a price is, beside what it costs.
--
-- A price row held three integers: two rates and a discount. That is enough to compute a cost and
-- not enough to route on, because it cannot say *why* a number is low. A promotional rate and a
-- permanent one looked the same, so the cheapest route could follow a discount that expires
-- tomorrow; and a number of unknown provenance looked as good as a published list price.
--
-- `free` is a fact about the model rather than a zero rate: a local model costs nothing because
-- nobody bills for it, and a provider's free tier costs nothing until the tier is used up. The
-- column says which of these a row means, and a row with `free = 1` never computes a charge.
--
-- `discount_until` is the second at which `discount_percent` stops applying, or null for a
-- discount with no end. A route compares the cost *now*, which is the only honest comparison: a
-- call made today is not charged next month's price.
--
-- `source` and `confidence` are provenance. A price an operator typed from a pricing page and a
-- price a provider reported through its own API are not equally trustworthy, and a tie between two
-- equally cheap models is broken by the better-evidenced one. Neither column changes arithmetic;
-- they change which model wins a tie and what the audit row can say about why.
--
-- There is no per-price free-quota column. A quota is what a grant carries (`token_cap_month`,
-- `cost_cap_month_micros`), and a second allowance on the price row would be a cap nobody checks.
ALTER TABLE model_prices ADD COLUMN free INTEGER NOT NULL DEFAULT 0;
ALTER TABLE model_prices ADD COLUMN discount_until INTEGER;
ALTER TABLE model_prices ADD COLUMN source TEXT;
ALTER TABLE model_prices ADD COLUMN confidence TEXT NOT NULL DEFAULT 'unknown';
