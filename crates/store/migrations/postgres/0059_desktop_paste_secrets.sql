-- A paste is allowed even when it looks like a secret, and it says so.
--
-- The local clipboard refuses to hand a secret to a caller that has no reason to
-- have one. A desktop paste is a different case: a person pasting a password into
-- a session is the whole point of a clipboard, and refusing it would make the
-- feature useless in the one place it is most needed. The refusal is replaced by a
-- record — the shape that matched, kept as text — so a paste of a credential is
-- visible afterwards instead of being either blocked or silent.
ALTER TABLE desktop_transfers ADD COLUMN sensitive_reason TEXT NOT NULL DEFAULT '';
