-- Team accounts: more than one person can hold an account.
--
-- The same change as the SQLite migration of this version, written the way
-- PostgreSQL does it: the constraint is dropped and added, and no table is
-- rebuilt. There is no single-owner trigger to drop here beyond the one the
-- first migration created, and dropping the table would take the foreign keys
-- that point at it with it.
ALTER TABLE users DROP CONSTRAINT users_role_check;
ALTER TABLE users ADD CONSTRAINT users_role_check
    CHECK (role IN ('owner', 'admin', 'member'));

DROP TRIGGER users_single_owner ON users;
DROP FUNCTION aerie_users_single_owner();
