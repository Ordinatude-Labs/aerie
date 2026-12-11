-- A routine may ask its provider for a reasoning effort. The value is opaque: `none`, `minimal`,
-- `low`, `medium`, `high`, and `xhigh` are the levels Hermes exposes, and a provider clamps what
-- it does not support. An empty value is the provider's default and sends no `reasoning_effort`
-- key in the chat request.
ALTER TABLE routines ADD COLUMN reasoning_effort TEXT NOT NULL DEFAULT '';
