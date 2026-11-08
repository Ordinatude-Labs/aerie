-- A base URL that ends in the path the client appends.
--
-- A provider's base URL is the part a request path is appended to, and the hub appends
-- `/chat/completions` itself. A URL copied from a provider's documentation is often the *request*
-- URL — `https://api.example.com/v1/chat/completions` — and storing it as typed asks for the path
-- twice, so every message answers `404 Not Found` and reads like the endpoint is down. Writes are
-- normalised now (`providers::clean_base_url`, ADR 0042); this is the row that was already there.
--
-- `replace` and `LIKE` are the same in both dialects, so this migration is one shape in both sets.
UPDATE model_providers
SET base_url = replace(base_url, '/chat/completions', '')
WHERE base_url LIKE '%/chat/completions';

UPDATE model_providers
SET base_url = replace(base_url, '/completions', '')
WHERE base_url LIKE '%/completions';
