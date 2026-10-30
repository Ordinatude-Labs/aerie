-- What one API key may reach.
--
-- An empty list means "no limit", so a key issued before this column existed keeps
-- working. `models` names the model identifiers the key may ask for, and `machines`
-- names the machines a tool call from this key may target.
ALTER TABLE api_keys ADD COLUMN models_json TEXT;
ALTER TABLE api_keys ADD COLUMN machines_json TEXT;
