-- The manifest that a plugin was installed from.
--
-- The `plugins` row holds what the hub needs to show and audit a plugin, and
-- not what it needs to start one: the entry point, the capability list, and the
-- sandbox requirements live in the manifest. Without the document the hub could
-- describe a plugin and not run it, so the installed manifest is stored here.
--
-- The column holds the canonical JSON that `manifest_sha256` covers, so a read
-- can verify the document again and a hand edit stops the plugin from starting.
--
-- The column is null for a row that was stored before this migration. Such a
-- row cannot start, and the hub refuses it with a reason rather than guessing
-- an entry point.

ALTER TABLE plugins ADD COLUMN manifest_json TEXT;
