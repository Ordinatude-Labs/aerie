-- A privilege grant stops being one, and the class that decided it is what says when.
--
-- Migration 0106 promised `expires_at` — "when any grant stops being one" — and `decide()` never
-- wrote it, so a grant was forever unless it was a `once` that had been spent. ADR 0044's grants are
-- short-lived: an `always` is the exact action until it is revoked *or* its class's limit passes, and
-- `aerie_policy::RiskClass::max_grant_secs` is that limit (R2 300s, R3 120s).
--
-- The class is what the decision was made under, and it is not recoverable from `tool` or
-- `action_json` afterwards: the same tool is R1 for one argument vector and R3 for another. It is
-- written when the card is raised, beside the action, and `decide()` reads it to compute the expiry.
-- A row from before this migration has no class; `decide()` treats that as R2, the class the policy
-- crate gives an unknown action, so an old pending card gets the more careful limit rather than none.
ALTER TABLE privileges ADD COLUMN risk TEXT;

-- A grant is looked up by what it allows and by whether it is still one; the expiry is part of that
-- question, so it is part of the index.
CREATE INDEX privileges_expiry ON privileges (expires_at);
