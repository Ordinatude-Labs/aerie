-- A schedule belongs to a bot.
--
-- A person schedules work for a persona, not for an installation: "Tank watches this page every
-- morning" is the assistant's job, and the transcript of what it found belongs to that bot's
-- conversation. The scheduler already fires a schedule as a task on a machine; what was missing is who
-- it is for, which is what the window's list is organised by.
--
-- An empty value is the installation's own schedule, made by the command line before this existed.
ALTER TABLE schedules ADD COLUMN bot TEXT NOT NULL DEFAULT '';
