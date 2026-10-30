-- What a trigger requires of the body before it acts.
--
-- A webhook body is untrusted input. `require_keys` names the JSON keys that must
-- be present, and `filter` is `path=value`: the event is recorded as filtered, and
-- no work starts, when the body does not match. Neither value reaches the command.
ALTER TABLE triggers ADD COLUMN require_keys TEXT;
ALTER TABLE triggers ADD COLUMN filter TEXT;
