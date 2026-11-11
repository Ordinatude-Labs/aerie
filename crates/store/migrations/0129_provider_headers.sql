-- Extra headers a provider needs, such as Azure OpenAI's `api-key`.
--
-- Only the name is readable. The value is sealed with the installation's master key before the row
-- is written, because a header is often a second credential: a form that could read one back would
-- be a form worth stealing, and a listing that named only the header would leak nothing.
CREATE TABLE provider_headers (
    provider_id  TEXT NOT NULL,
    name         TEXT NOT NULL,
    sealed_value TEXT NOT NULL,
    updated_at   INTEGER NOT NULL,
    PRIMARY KEY (provider_id, name)
);
