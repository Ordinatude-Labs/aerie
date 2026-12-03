-- The role a board task needs, so "assign by role" has data to read.
--
-- Empty is a task that names no role, which is the default and remains valid: any member of the
-- squad may take it. A non-empty value is a bot role (§7.15), stored canonically by
-- `crates/store/src/board.rs`; the supervisor reads it to choose whom to assign the task to.
--
-- The role is a label and never a grant (ADR 0028, kept by ADR 0047). This column decides who is
-- eligible for the work; it changes nothing about what a bot may do.
ALTER TABLE board_tasks ADD COLUMN required_role TEXT NOT NULL DEFAULT '';
