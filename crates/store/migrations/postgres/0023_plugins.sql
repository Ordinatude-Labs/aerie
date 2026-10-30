-- Installed plugins, their grants, and the tools that they declare.
--
-- A plugin is installed only when its manifest verifies. The row holds the
-- manifest hash, the signature, and the key identifier, so an auditor can tell
-- which document was installed. A hand edit of the row changes the document
-- that the hash covers, and the row then stops verifying.
--
-- `permissions_json` holds the declared permissions as a document. The rows in
-- `plugin_permissions` are the grant, and nothing else: a permission that the
-- manifest did not declare has no row. An undeclared capability is denied.
--
-- A plugin has one exact version. Two rows cannot hold the same plugin at the
-- same version, because an install of another version is a new row, and an
-- install of the same version is a duplicate. A row keeps its history: the
-- table rejects DELETE, and an uninstall moves `state` to `uninstalled`.
--
-- `state` is one value from a closed set. A quarantined plugin keeps its tool
-- rows, and the state gates them, so a plugin that stops responding drops out
-- of the tool list without a loss of history.

CREATE TABLE plugins (
    id                 TEXT PRIMARY KEY,
    plugin_id          TEXT NOT NULL,
    kind               TEXT NOT NULL,
    name               TEXT NOT NULL,
    version            TEXT NOT NULL,
    publisher          TEXT NOT NULL,
    manifest_sha256    TEXT NOT NULL,
    signature          TEXT,
    key_id             TEXT,
    permissions_json   TEXT NOT NULL,
    enabled            BIGINT NOT NULL,
    verified_publisher BIGINT NOT NULL,
    state              TEXT NOT NULL CHECK (state IN (
                           'installed', 'quarantined', 'uninstalled'
                       )),
    installed_at       BIGINT NOT NULL,
    updated_at         BIGINT NOT NULL,
    UNIQUE (plugin_id, version)
);

CREATE TABLE plugin_permissions (
    plugin_id       TEXT NOT NULL REFERENCES plugins (id),
    permission_type TEXT NOT NULL CHECK (permission_type IN (
                        'network_host', 'file_root', 'secret_name', 'artifact_type'
                    )),
    value           TEXT NOT NULL,
    PRIMARY KEY (plugin_id, permission_type, value)
);

CREATE TABLE plugin_tools (
    plugin_id   TEXT NOT NULL REFERENCES plugins (id),
    tool_name   TEXT NOT NULL,
    schema_json TEXT NOT NULL,
    enabled     BIGINT NOT NULL,
    PRIMARY KEY (plugin_id, tool_name)
);

CREATE TRIGGER plugins_no_delete
BEFORE DELETE ON plugins
FOR EACH ROW EXECUTE FUNCTION aerie_refuse_write('plugins keep their history');
