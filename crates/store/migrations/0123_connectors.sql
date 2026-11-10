-- Connectors: an outbound interface to somebody else's system, and the record of every call made
-- through one.
--
-- §7.15, "External integrations (optional adapters)": the core exposes a generic connector interface
-- — read, query, create, update, delete, webhook — and the first connector is a generic HTTPS/REST
-- one with a request template, a response schema, and a credential reference. This migration is the
-- data behind that interface. It is not a GitHub integration: a `connectors` row names a host, a
-- path template, and a scope, and any system with an HTTP API can be reached without new code.
--
-- # A connector is scoped, and the scope is in the row
--
-- "Every connector is scoped to an environment, project, board, queue, or system. A connector cannot
-- reach a target outside its scope." `scope_kind` and `scope_id` are that sentence as data. The
-- scope is checked twice: the request's path must sit under one of `path_prefixes`, and the path may
-- not contain a segment equal to a denied project, repository, or mailbox (`connector_deny`). A
-- connector is one host and one port, so "outside its scope" cannot be a different server.
--
-- # The credential is a reference
--
-- `credential` and `write_credential` hold a `secret://` reference, the name of a vault entry, or a
-- `lease://` reference — never a value. The column is validated in code with the lab's grammar
-- (`aerie_store::lab::validate_secret_ref`), which has no `=`, no space, and no `+`, so a password
-- pasted here is refused before a row is written. The value is resolved at the moment of the call,
-- sealed behind the master key, and never stored in this table.
--
-- # The deny list is its own table, and the check happens first
--
-- A host, organization, project, repository, or mailbox a person denied is refused before the
-- request is built, even when the same host is in a connector's allowlist. The list is hub-wide and
-- not per connector, because a deny is a decision about the installation: "never talk to this
-- system" is not a statement about one bot's job. `value` is compared case-insensitively.
--
-- # Every write is a row before it is a request
--
-- §7.15: "Writes are queued, serialized, rate-limited, and logged in `requests.md`", and "Every
-- external write stores the request, the response, the status, and the request ID." A write inserts
-- a `connector_requests` row in state `queued`; exactly one row per connector may be `running`, so
-- two writes cannot overlap, and the oldest queued row is the next one. `id` is the request id, and
-- it is the same id the log in `requests.md` carries. The request text and the response body are
-- stored as sent and as received — a log that held only a summary would not be the record of what
-- left the machine.
--
-- # Pacing is counted from this table, not from a bucket in memory
--
-- A limit that lived in a process would reset on every restart and would not survive two hubs
-- sharing a database. The count of a connector's finished writes in the last `rate_window` seconds
-- is the answer, and a refusal names `rate_limit` and `rate_window`.
CREATE TABLE connectors (
    id                TEXT PRIMARY KEY,
    -- The name a tool argument uses. Unique: a connector is found by the name a model was given.
    name              TEXT NOT NULL UNIQUE,
    -- The adapter kind. `rest` is the only one this build ships; the column exists so a later
    -- adapter is a row and not a schema change.
    kind              TEXT NOT NULL,
    scope_kind        TEXT NOT NULL,
    scope_id          TEXT NOT NULL,
    -- One host and one port. A target outside them is refused before the request is built.
    host              TEXT NOT NULL,
    port              INTEGER NOT NULL,
    -- Newline-separated path prefixes the connector may reach, matched on a path boundary and
    -- case-insensitively.
    path_prefixes     TEXT NOT NULL,
    -- The path template, with `{name}` placeholders the caller fills. A value may not escape the
    -- path: no `..`, no `?`, no `#`, no control character.
    request_template  TEXT NOT NULL,
    -- A JSON object. The build checks `required` top-level keys; it is not a full JSON Schema
    -- validator, and the guide says so rather than implying one.
    response_schema   TEXT NOT NULL DEFAULT '',
    credential        TEXT NOT NULL DEFAULT '',
    write_credential  TEXT NOT NULL DEFAULT '',
    -- Whether this connector may reach a private or loopback address. Off by default: a bot that
    -- could be talked into a request should not be able to reach the installation's own network.
    allow_private     INTEGER NOT NULL DEFAULT 0,
    -- Whether a DELETE may run through this connector at all. Off by default, and a delete is R2
    -- besides: no connector setting replaces the card.
    allow_delete      INTEGER NOT NULL DEFAULT 0,
    rate_limit        INTEGER NOT NULL,
    rate_window       INTEGER NOT NULL,
    enabled           INTEGER NOT NULL DEFAULT 1,
    created_by        TEXT,
    created_at        BIGINT NOT NULL
);

-- Who may use one connector, and whether they may read, write, or both.
--
-- This table is the authority for "only the integrator holds external write tokens". The `integrator`
-- role is a label a squad gives a bot; ADR 0047 forbids a role from deciding what a tool may do. So
-- the decision is made here: a connector whose `write_credential` is set is offered for a write only
-- to a bot this table gives `may_write` on it. A role reads no row in this table and grants nothing.
CREATE TABLE connector_assignments (
    connector_id  TEXT NOT NULL REFERENCES connectors (id),
    bot_id        TEXT NOT NULL REFERENCES bots (id),
    may_read      INTEGER NOT NULL,
    may_write     INTEGER NOT NULL,
    assigned_by   TEXT,
    assigned_at   BIGINT NOT NULL,
    PRIMARY KEY (connector_id, bot_id)
);

-- The hub-wide deny list: hosts, organizations, projects, repositories, and mailboxes.
--
-- A row here beats a connector's allowlist. `kind` is `host`, `path`, `organization`, `project`,
-- `repository`, or `mailbox`; `value` is compared case-insensitively. A host matches itself and its
-- subdomains; a path matches by prefix; an organization, project, repository, or mailbox matches the
-- connector's scope id and any path segment equal to it.
CREATE TABLE connector_deny (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    value       TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT '',
    created_at  BIGINT NOT NULL,
    UNIQUE (kind, value)
);

-- One call through one connector: the request, the response, the status, and the request id.
--
-- The row is inserted *before* the request is sent, in state `queued` for a write and `running` for
-- a read, so a call that never returns is still a visible row and not a silent gap. `request` is the
-- text as sent, with the credential header redacted to the reference it came from; `response` is
-- capped by the transport and is the body as received. `status` is the HTTP status, or null while
-- the call has none. `refusal` says why a call did not leave, and a refused call is a row too: "was
-- it refused?" is a question the log has to answer.
CREATE TABLE connector_requests (
    id            TEXT PRIMARY KEY,
    connector_id  TEXT NOT NULL REFERENCES connectors (id),
    bot_id        TEXT REFERENCES bots (id),
    op            TEXT NOT NULL,
    method        TEXT NOT NULL,
    url           TEXT NOT NULL,
    request       TEXT NOT NULL,
    idempotent    INTEGER NOT NULL,
    state         TEXT NOT NULL,
    status        INTEGER,
    response      TEXT NOT NULL DEFAULT '',
    refusal       TEXT NOT NULL DEFAULT '',
    approval      TEXT NOT NULL DEFAULT '',
    created_at    BIGINT NOT NULL,
    started_at    BIGINT,
    finished_at   BIGINT
);

CREATE INDEX connector_requests_queue ON connector_requests (connector_id, state, created_at);
CREATE INDEX connector_requests_pace ON connector_requests (connector_id, state, finished_at);
