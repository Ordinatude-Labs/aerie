-- The hub certificate authority and the certificates it issues.
--
-- The authority certificate and key are opaque PEM text in the settings table,
-- because the hub crate generates them and the store does not parse them. A
-- machine certificate row keeps the expiry, so a renewal can be refused before
-- the TLS handshake fails. Revocation is a flag: the certificate stays for the
-- audit trail, and a renewal must not replace it.

CREATE TABLE machine_certs (
    machine_id TEXT PRIMARY KEY,
    cert_pem   TEXT NOT NULL,
    not_after  INTEGER NOT NULL,
    revoked    INTEGER NOT NULL DEFAULT 0
) STRICT;
