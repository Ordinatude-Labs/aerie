-- A done routine may deliver its result to one existing notification channel. The column names a
-- channel by name; an empty value means the inbox is the only destination, which is the behaviour
-- every earlier routine has. A channel that does not exist or is disabled is refused when the
-- routine is added, so a run never discovers a missing destination after it has spent the budget.
ALTER TABLE routines ADD COLUMN deliver TEXT NOT NULL DEFAULT '';
