-- What kind of work a board task is, as a pack's task-type identifier.
--
-- Empty is a task that declares no type, which is the default and remains valid: a task type is a
-- template with an evidence rule, not a requirement. The type is resolved across the enabled packs
-- when the task is read, so switching or removing a pack changes what a task of that type is told to
-- show, and no copy of the rule lives on the row.
ALTER TABLE board_tasks ADD COLUMN task_type TEXT NOT NULL DEFAULT '';
