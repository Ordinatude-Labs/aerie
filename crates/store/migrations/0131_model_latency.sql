-- How quickly a model is expected to answer: fast, standard, or slow.
--
-- A recorded claim, like a capability word and a quality score: a model with no row is `standard`,
-- because "nobody recorded it" is not "it is fast". Routing can exclude a class when a caller needs
-- an answer now, and nothing about this column changes a risk class or a permission.
ALTER TABLE model_traits ADD COLUMN latency TEXT NOT NULL DEFAULT 'standard';
