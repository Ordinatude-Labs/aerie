-- A signed connector-adapter manifest, and the connector row it became.
--
-- An adapter is data over the one REST connector: a host, a scope kind, path prefixes, and named
-- operations. A preset ships that data in the binary; this table records a document a publisher
-- signed and installed. The row keeps the manifest's hash, signature, and key id, so an auditor can
-- tell which document produced which connector.
--
-- Installing one writes an ordinary `connectors` row. It grants nothing by itself: the credential
-- references are chosen by the operator at install, an assignment is still required, and every call
-- still goes through `authorise`, the deny list, the transport, and the tool gate.
CREATE TABLE connector_adapters (
    -- The adapter identifier from the manifest. One installed version per identifier.
    adapter_id      TEXT PRIMARY KEY,
    version         TEXT NOT NULL,
    publisher       TEXT NOT NULL,
    -- The canonical SHA-256 of the document that was verified.
    manifest_sha256 TEXT NOT NULL,
    -- The detached Ed25519 signature over the canonical content, in hex.
    signature       TEXT NOT NULL,
    -- The identifier of the signing key, derived the same way a hub key id is.
    key_id          TEXT NOT NULL,
    -- The connector the adapter was installed as. Unique: one adapter owns one connector row.
    connector_name  TEXT NOT NULL UNIQUE REFERENCES connectors (name),
    -- The exact document, so a later reader can re-verify what was installed.
    document        TEXT NOT NULL,
    installed_at    BIGINT NOT NULL
);
