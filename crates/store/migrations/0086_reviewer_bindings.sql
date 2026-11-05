-- The model a reviewer's credential spends.
--
-- §7.49.134 compares the worker's model with the reviewer's model, and the reviewer's model came
-- from the caller. A caller that named the wrong model defeated the separation without touching
-- the check: the comparison passed because the name it compared was the one it had just supplied.
--
-- A binding is the member and the API key they review with. The model is read from the binding, so
-- the name is a fact about the credential rather than a field in a request. A key is a credential a
-- person already holds and can already spend; binding it to a model is what makes "this reviewer
-- uses this model" a statement somebody can check.
--
-- `model` is the model that key spends for review. It is not the key's own scope list, because a
-- scope says what a key *may* ask for and a binding says what this reviewer *does* ask for, and a
-- reviewer with a choice of two families has no fixed family to be separated by.
CREATE TABLE IF NOT EXISTS reviewer_bindings (
    id         TEXT PRIMARY KEY,
    member_id  TEXT NOT NULL REFERENCES team_members (id) ON DELETE CASCADE,
    key_id     TEXT NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    model      TEXT NOT NULL,
    bound_by   TEXT REFERENCES users (id),
    bound_at   INTEGER NOT NULL,
    UNIQUE (member_id)
);

CREATE INDEX IF NOT EXISTS reviewer_bindings_key ON reviewer_bindings (key_id);
