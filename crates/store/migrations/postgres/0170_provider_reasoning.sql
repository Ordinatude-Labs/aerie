-- A provider reads the per-job reasoning effort in its own request shape. `openai` is the top-level
-- `reasoning_effort` key that OpenAI, NeuralWatt, Nous Portal, Ollama, and vLLM use; `openrouter` is
-- OpenRouter's `{"reasoning":{"effort":...}}` object; `omitted` sends no key for a strict
-- OpenAI-compatible endpoint that rejects a field it does not know. The parser is closed, so a row
-- with any other value is refused rather than guessed. A row written before this column existed is
-- `openai`, which is the shape every earlier request sent.
ALTER TABLE model_providers ADD COLUMN reasoning TEXT NOT NULL DEFAULT 'openai'
    CHECK (reasoning IN ('openai', 'openrouter', 'omitted'));
