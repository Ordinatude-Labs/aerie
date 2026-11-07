-- What a model can do, how good it is, which one is pinned, and which suggestions are refused.
--
-- Routing had two inputs a person could set: a price and, since `0095`, a provider's residency. It
-- could not express "this work needs tool calling", "not below this quality bar", "use this model
-- for this project", or "never suggest a smaller model for this kind of task". Those are four
-- different statements and they live in three tables, because they are changed by different people
-- for different reasons.
--
-- `model_traits` is what a model can do and how it scores. `capabilities_json` is a list of words
-- (`tools`, `vision`, `reasoning`, `long-context`) and is compared, never interpreted: a capability
-- this build does not know is still a capability a requirement can name. `quality` is an integer a
-- person assigns, on any scale they like, as long as they use one scale. A model with no row has no
-- claims, and a requirement excludes it — the same rule as residency, because "nobody recorded it"
-- and "it does not have it" must not be the same answer.
--
-- `model_pins` names one model for one scope. A pin is a request, not a permission: the grant, the
-- residency requirement, and the budget still apply, so a pin on a model the caller may not use is
-- refused with the reason the grant gave.
--
-- `model_preferences` is the answer to a right-sizing suggestion, remembered by scope and task
-- class. `allow` and `deny` apply to the next suggestion; `allow-always` and `deny-always` silence
-- that class until the row is changed. The four values are separate rows rather than a boolean
-- because "no" and "never again" are different answers and a person gives them deliberately.
CREATE TABLE model_traits (
    provider_id       TEXT NOT NULL,
    model             TEXT NOT NULL,
    capabilities_json TEXT NOT NULL DEFAULT '[]',
    quality           INTEGER NOT NULL DEFAULT 0,
    updated_at        BIGINT NOT NULL,
    PRIMARY KEY (provider_id, model)
);

CREATE TABLE model_pins (
    id         TEXT PRIMARY KEY,
    scope_type TEXT NOT NULL CHECK (scope_type IN ('installation', 'user', 'project')),
    scope_id   TEXT NOT NULL,
    provider   TEXT NOT NULL,
    model      TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (scope_type, scope_id)
);

CREATE TABLE model_preferences (
    id         TEXT PRIMARY KEY,
    scope_type TEXT NOT NULL CHECK (scope_type IN ('installation', 'user', 'project')),
    scope_id   TEXT NOT NULL,
    task_class TEXT NOT NULL,
    decision   TEXT NOT NULL CHECK (decision IN ('allow', 'allow-always', 'deny', 'deny-always')),
    created_at BIGINT NOT NULL,
    UNIQUE (scope_type, scope_id, task_class)
);
