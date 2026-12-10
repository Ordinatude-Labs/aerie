# 0064: The transport set is wider than REST, and each transport keeps the same gate

Status: accepted. Built in §7.49.339.

Parent: [docs/README.md](../README.md).

Amends: [ADR 0047](0047-phase-7-is-resumed.md). It keeps the connector row and the one gate; it
widens the socket the row may use.

## Context

§7.15 names optional adapters, and this tree built the REST connector and six HTTP presets. It also
named FreeScout, email, a SIEM, and a read-only SQL connector as **not built**. Three of those do not
speak HTTP: email sends through SMTP and reads through IMAP, a SIEM usually receives syslog, and SQL
needs a database wire protocol. A REST request template cannot describe any of them, and pretending
it could would put a credential and a write where the HTTP checks do not look.

The risk a wider transport set brings is a second execution path: a SQL call that skips the scope,
an SMTP send that skips the write queue, or a syslog event that skips the audit row. That is the
thing this decision refuses.

## Decision

**The connector row is unchanged in what it authorises. It gains a protocol.** `connectors.kind` is
one of `rest`, `sql`, `smtp`, `imap`, or `syslog`. Every kind goes through
`aerie_store::connectors::authorise`, the hub-wide deny list, the credential-reference grammar, the
write queue (`begin`, `claim`, `pace`), and one `connector_requests` row. The hub dispatches on the
kind in `connector::call_operation_dispatch`; there is no second gate and no second audit.

**The protocols, exactly.**

- `rest`: HTTPS request and response through `crates/hub/src/http.rs`. Its transport is unchanged.
- `sql`: one parameterised read statement over `sqlx` against the database named by the resolved
  secret. It speaks the database's own wire protocol through `sqlx` (SQLite and Postgres in this
  build). It cannot write, cannot run more than one statement, cannot read a connection string from
  a column, and cannot exceed a fixed row count or a 15-second deadline.
- `smtp`: an SMTP submission through `crates/hub/src/smtp.rs`, with `AUTH PLAIN` when a credential
  is present. A remote target uses TLS with the public roots; a plaintext remote target is refused.
  It cannot read a mailbox, cannot receive, and cannot retry a send.
- `imap`: an IMAP search and fetch through `crates/hub/src/imap.rs`, with `LOGIN` when a credential
  is present. A remote target uses TLS with the public roots; a plaintext remote target is refused.
  It cannot send, cannot delete, and cannot store a message.
- `syslog`: one UDP datagram in RFC 5424 form through `crates/hub/src/connector_transports.rs`. It
  cannot read, cannot receive, cannot authenticate, and refuses an event above 8 KiB.

**A write is allowed only when the operator and the operation both allow it.** SMTP and syslog are
`create` operations. SQL and IMAP are read operations, and a SQL write is refused by construction in
`is_read_only_statement`, again in the transport, and by the statement's own single-statement rule.
A connector of any kind refuses a delete unless `allow_delete` is set, and the tool gate still cards
every write.

**A credential reaches a transport only through the broker's lease.** A connector stores a
`secret://`, `lease://`, or vault entry **reference**. The value is resolved at the moment of the
call by `connector::credential`, which opens a lease only when it is granted and unexpired. The value
reaches SMTP, IMAP, or the SQL connection string as a `SecretValue`, never as a row value, and the
request text that the log keeps holds no secret. A SQL connection string is therefore never a
column, and a bot never sees it.

**A signed adapter manifest still describes REST only.** `Transport` names all five protocols so a
reader has one closed set, but an `Adapter` document that names a non-REST transport is a parse
refusal: a manifest has a host, a path prefix, and HTTP operations, and it cannot describe a
connection string, a mailbox login, or a syslog datagram.

## Consequences

- A deployment that uses FreeScout adds an ordinary HTTP preset. A deployment that needs email adds
  an `smtp` row to send and an `imap` row to read. A SIEM adds a `syslog` row. A reporting task adds
  a `sql` row with one reviewed statement.
- Every one of those rows is scoped, denied, queued, paced, carded, and logged exactly as a REST
  row is. Disabling the connector stops it, and a request row is evidence.
- The SQL row's `host` is a label, because the real target is the operator's connection string. The
  deny list still matches the label and the scope name; the private-address lookup is skipped for
  SQL because that address is behind the secret, which a bot cannot change. This is a named limit.
- A transport that fails writes one `failed` row and is not retried. A read is sent once at this
  layer.
- Email is two rows because one row has one host and one port. The guide says so rather than hiding
  it behind a composite kind.

## Alternatives considered

- **One `email` kind with both ports.** Rejected: it needs two host/port pairs and two credential
  references on one row, and the scope check would have to guess which target an operation reaches.
- **A raw SQL string supplied by the model.** Rejected: it makes the model the author of the query
  and needs a full parser to prove read-only. The statement is operator data on the row.
- **A new queue or a new audit table per transport.** Rejected: the existing row already serialises
  a write and already records what left and what came back. A second table is a second place to
  forget.
- **Let a manifest name SMTP, IMAP, syslog, or SQL.** Rejected: the document has no field for a
  connection string or a mailbox login, and inventing one would let a signed file choose a target
  the operator never saw.

## References

- [ADR 0047: the Phase 7 track is resumed](0047-phase-7-is-resumed.md)
- [ADR 0017: notification transports and what they may carry](0017-notification-transports.md)
- `crates/store/src/connectors.rs` (`KINDS`, `add`, `authorise`, `is_read_only_statement`)
- `crates/store/src/connector_adapters.rs` (`Transport`)
- `crates/hub/src/connector.rs` (`call_transport`, `call_operation_dispatch`)
- `crates/hub/src/connector_transports.rs` (SQL, SMTP, IMAP, syslog)
- `crates/store/migrations/0166_connector_transports.sql`
- [operations/connectors.md](../operations/connectors.md)
