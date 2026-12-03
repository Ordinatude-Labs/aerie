-- An adapter may declare several named operations, each with its own method and path template.
--
-- The row still keeps `request_template`: it is the old single-template shape, and a row written
-- before this migration loads as one operation per interface operation over that template. A row
-- written after it keeps a JSON array of `{name, op, method, template}` here. The operation's `op`
-- (read, query, create, update, delete, webhook) still decides the credential, the write queue, the
-- card, and the retry rule, so storing the method cannot make a write look like a read.
ALTER TABLE connectors ADD COLUMN operations TEXT NOT NULL DEFAULT '';
