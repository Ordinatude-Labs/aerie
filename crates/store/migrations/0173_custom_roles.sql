-- Custom role names beyond the seven built-in roles.
--
-- A role is a label, never a capability: this table stores only a name and when it was created.
-- A custom role starts with no capabilities and nothing in the gate, the risk classes, or the
-- container reads a role, so there is no permission column to add.
CREATE TABLE custom_roles (
    name       TEXT PRIMARY KEY,
    created_at BIGINT NOT NULL
);
