# Connectors

Status: built, except where this page says otherwise (§7.49.291). A connector is the core's generic
way to reach somebody else's system. It is **not** a GitHub SDK: a connector is a row naming a host,
a scope, named operations with their own method and path template, and a credential **reference**.
The built-in presets are shapes over that one REST connector, not vendor code.

Parent: [docs/README.md](../README.md). Decision: [ADR 0047](../decisions/0047-phase-7-is-resumed.md).

## Setting one up

Without a preset, the older single-template form still works:

```console
aerie-hub connector add <name> --scope-kind project --scope-id <name> --host <host> --port 443 \
  --path /repos --template '/repos/{owner}/{repo}/issues' --credential <vault-name>
```

With a preset, the host, port, path prefixes, default scope kind, and operations are filled in; the
person still names the scope and chooses the credential references:

```console
aerie-hub connector presets
aerie-hub connector add github --preset github --scope-id aerie \
  --credential secret://ci/github/read --write-credential secret://ci/github/write
```

`connector presets` writes nothing. It and `GET /connectors` list the same built-ins, and the
window's connector add form offers them by name. A preset's host is the API host; Jira, ServiceNow,
and Zendesk use a placeholder host such as `your-domain.atlassian.net`, which the person replaces
with their own. A delete operation is declared by GitHub, Azure DevOps, Jira, Linear, ServiceNow,
and Zendesk, but `--allow-delete` is still off unless a person passes it, and the delete is still a
card.

`connector assign <name> --bot <bot> [--write]` is the authority: the role is a label and this row is
what the tools read. `connector deny <kind> <value> --note <sentence>` refuses a target before any
call, and `connector list` prints the connectors and the deny list. The loopback route
`GET`/`POST /connectors` is what the window panel reads and writes; it returns the connectors, the
deny list, the allowed scopes, and the presets. Its add body accepts `preset` and an `operations`
array, so a panel or a script can declare an adapter without the CLI.

The window's empty connector list names the next action — add the first one with the form directly
below it — rather than leaving a blank card.

## Operations and presets

An adapter declares several **named operations**. Each operation has a name a call passes as
`operation`, a semantic `op` (`read`, `query`, `create`, `update`, `delete`, or `webhook`), an HTTP
method, and a path template. The semantic `op` is still what decides the credential, the write
queue, the card, the delete flag, and the retry rule; the stored method only says how that adapter
spells the request. A read or query is `GET` or `POST` (GraphQL queries use `POST`), a create is
`POST`, an update is `PUT`, `PATCH`, or `POST`, a delete is `DELETE` or `POST`, and a webhook has no
outbound method. That agreement is validated when the connector is added.

A call may say `{"operation":"comment"}`; without it, the old `{"op":"create"}` selects the first
operation with that meaning, and a call with neither uses the connector's default operation (the
first non-webhook one). An operation's path is checked by the same `authorise` call as the old
template: the host must be the connector's one host, the path must sit under a declared prefix, and
the hub-wide deny list is checked first. The credential is the read reference for a read or query
and the write reference for a create, update, or delete.

A row written before this model has only `request_template`. It loads as one operation per interface
operation over that template (`read`, `query`, `create`, `update`, `delete`), with `read` as the
default, so an old connector keeps working. New writes also store a JSON `operations` column
(migration `0157`); the old `request_template` column remains as the default's template for a reader
that still looks at it.

The built-in presets are:

| Preset | Host | Default scope | Declared operations |
|---|---|---|---|
| `github` | `api.github.com` | project | read, query, create, comment, update (`PATCH`), delete |
| `azure-devops` | `dev.azure.com` | project | read, query, create, update (`PATCH`), delete |
| `jira` | `your-domain.atlassian.net` | project | read, query, create, update (`PUT`), delete |
| `linear` | `api.linear.app` | project | read, query, create, update, delete, all GraphQL `POST` to `/graphql` |
| `servicenow` | `your-instance.service-now.com` | system | read, query, create, update (`PATCH`), delete |
| `zendesk` | `your-subdomain.zendesk.com` | queue | read, query, create, update (`PUT`), delete |
| `freescout` | `your-freescout.example.com` | queue | read, query, create, reply, update (`PUT`), delete |

Email, a SIEM, and read-only SQL are **not** HTTP presets. They are separate transport kinds with
their own targets and credential rules: `smtp`, `imap`, `syslog`, and `sql` (ADR 0064). They are
added with `connector add --kind`, and they keep the same scope, deny list, credential reference,
queue, and request log as a REST connector.

```console
aerie-hub connector add helpdesk --preset freescout --scope-id support \
  --credential secret://ci/freescout/read --write-credential secret://ci/freescout/write

# One row to send mail, one to read it: a row has one host and one port.
aerie-hub connector add mail-out --kind smtp --host smtp.example.com --port 587 \
  --scope-kind system --scope-id mail --login alerts@example.com \
  --write-credential secret://ci/mail/password
aerie-hub connector add mail-in --kind imap --host imap.example.com --port 993 \
  --scope-kind system --scope-id mail --login alerts@example.com \
  --credential secret://ci/mail/password

aerie-hub connector add siem --kind syslog --host siem.example.com --port 514 \
  --scope-kind system --scope-id security --write-credential ""
aerie-hub connector add tickets --kind sql --host reporting --port 5432 \
  --scope-kind system --scope-id reporting --statement \
  'SELECT id, state FROM tickets WHERE state = $1' --credential secret://ci/reporting/dsn
```

A SQL connector is read-only. The statement is checked when the row is written and again before it
runs, it is one `SELECT` or `WITH` statement, the connection string comes from the secret reference
and is never a column, and the read is bounded to 1,000 rows and 15 seconds. A write statement is
refused by construction. A SQL connector names a logical host; the real target is inside the
operator's connection string, which a bot cannot change.

A connector has one host and one port, so email is two rows: `smtp` sends and `imap` reads. Both
use TLS with the public roots for a remote host, and a plaintext remote target is refused. A syslog
event is one RFC 5424 UDP datagram and is refused above 8 KiB. None of these transports retries a
write.

## Signed adapter manifests

A third party can ship an HTTP adapter without adding Rust to this tree. The document is a
**signed connector-adapter manifest**: a host, a default scope kind, path prefixes, named operations,
and an optional response schema. Installation verifies it and writes an ordinary connector row. It
grants nothing else.

```console
aerie-hub connector install-adapter ./example-adapter.json \
  --key <publisher-public-key-hex> --scope-id aerie \
  --credential secret://ci/adapter-read --write-credential secret://ci/adapter-write
aerie-hub connector adapters
aerie-hub connector remove-adapter example-adapter
```

The manifest's `key_id` has to be the identifier `aerie_store::hub_keys::identifier` derives from a
public key named with `--key`, which is the same key-id rule a pack uses. The signature is Ed25519
over the canonical JSON of every field except `hash`, `signature`, and `key_id`, verified by the same
`aerie_installer::signature::verify_detached` the plugin manifest and a file pack use. An unsigned
document, a signature by an unknown key, a bad signature, and an edit after signing are all refused
before any row is written. `--sha256` optionally pins the canonical content hash.

The document has no field for a capability, a credential, a bot, a risk class, or a policy override,
and unknown fields are a parse error. `connector_adapters::Transport` names `rest`, `smtp`, `imap`,
`syslog`, and `sql`, but a signed manifest can describe **only** `rest` (ADR 0064): it has a host, a
path prefix, and HTTP operations, and it has no field for a connection string or a mailbox login. A
manifest that names another transport is a parse refusal before any row is written. The operator
still chooses the scope id, the credential references, the rate limit, and whether a delete or a
private address is allowed. Installing one assigns no bot, and every call still goes through the
connector's scope, the hub-wide deny list, the credential resolver, the write queue, and the tool
gate. `connector remove-adapter` refuses when the connector has request rows, because that log is
evidence; disable the connector instead.

FreeScout is an HTTP API and is a built-in preset. Email, a SIEM, and read-only SQL are built as
separate transport kinds, not as manifests or presets: SMTP/IMAP, syslog, and a database wire
protocol are not an HTTP request template.

## The specification, bullet by bullet

§7.15, "External integrations (optional adapters)", is the specification. Each bullet is answered
with what is in this build, or with an honest sentence saying it is not.

| Bullet | Answer |
|---|---|
| A generic connector interface: read, query, create, update, delete, webhook. | **Built.** `aerie_store::connectors::Op` is those six names; `parse` refuses anything else. Each named operation declares its own method and template, and the operation keeps its meaning: a read or query is `GET` or `POST`, a create is `POST`, an update is `PUT`, `PATCH`, or `POST`, and a delete is `DELETE` or `POST`. Webhook is the one operation that is **inbound** — see its row below. |
| The first connector is a generic HTTPS/REST one: a request template, a response schema, a credential reference. | **Built, now with named operations.** `connectors` (migration `0123`, extended by `0154` for groups and `0157` for operations) holds the old `request_template`, a JSON `operations` array, `response_schema`, and `credential` / `write_credential`. Each operation has its own method and template, so one adapter can spell a read, a query, and a create differently. The transport is [`crates/hub/src/http.rs`](../../crates/hub/src/http.rs): TLS with the public roots for every non-loopback host, a connect and read timeout, and a response cap. A plaintext remote target cannot be expressed. |
| Every connector is scoped to an environment, project, board, queue, or system. A connector cannot reach a target outside its scope. | **Built.** `scope_kind` is one of those five; the connector has **one host and one port** and a newline-separated list of path prefixes. `connectors::authorise` refuses a different host, and a path outside every prefix, before a request is built. A `{name}` value may not contain `/`, `?`, `#`, `..`, a space, or a control character, so a value cannot grow a new path segment after the check. |
| A hard deny list covers hosts, organizations, projects, repositories, mailboxes. A denied target is refused before the request is made. | **Built.** `connector_deny` is hub-wide and is checked **first**: a host on the list is refused even when the connector allows it, and the refusal names the entry and its note. Hosts match themselves and their subdomains; paths match by prefix on a segment boundary; an organization, project, repository, or mailbox matches the connector's scope id or any path segment. Matching is case-insensitive. |
| Only the `integrator` role holds external write tokens. Other bots ask the integrator. | **Built, as an assignment and not a role check.** ADR 0047: a role never grants a capability and no code path may read a role when it decides what a tool may do. So the **token** is what is integrator-scoped: `connector_assignments` gives a bot `may_read` / `may_write` on one connector, and `connector_write` refuses a bot with no `may_write` row **before** a card is raised, telling it to ask the integrator. The `integrator` role is a label a squad gives a bot; `connector_assignments` is the authority, and no function in `crates/store/src/connectors.rs` takes a role. |
| Reads are allowed by role. Writes are queued, serialized, rate-limited, and logged in `requests.md`. | **Built.** A read needs a read (or write) assignment and is R1 — no card. A write is a row in `connector_requests` in state `queued` **before** the request, exactly one row per connector may be `running`, so two writes never overlap; the tool waits its turn in a bounded 30-second loop and names the queue when it gives up. Pacing is counted from the finished and attempted rows inside `rate_window`; a refusal names `rate_limit` and `rate_window` (`Busy`). A write appends one line to the squad workspace's `requests.md` through `squad_workspace::write` — the lock and the append-only rule are that function's, and nothing appends behind it. |
| A publish, merge, close, delete, send, or policy change requires a human approval bound to the exact action — the same gate as a host command. | **Built for every write, and a delete is narrower still.** `connector_write` is R2 in `aerie_policy::tools::risk_of`; it goes through `Gate` with an action of `{connector, operation, op, method, path, body-hash}`, so a grant for one publish does not authorise the next. A delete additionally needs `allow_delete` on the connector, which is off by default and refused with a sentence. There is no connector setting that replaces the card. |
| The integrator retries only idempotent reads. Writes are never retried blindly. | **Built.** `Op::retryable` is true for read and query only; the transport tries a read twice and a create, update, or delete once, and the row records `idempotent`. A failed write is `failed` with its reason and is not re-sent. |
| Every external write stores the request, the response, the status, and the request id. | **Built.** `connector_requests` holds the redacted request text, the response body, the HTTP status, and the row's own `id` — which is the request id the tool reports and the id a line in `requests.md` carries. The credential's **reference** replaces the header value in the log, never the value. |
| No adapter is hardcoded; a deployment that does no software development uses a different connector or none. | **True of the code: five transport kinds, seven data-only presets, and signed HTTP manifests.** `kind` is one of `rest`, `sql`, `smtp`, `imap`, or `syslog`. GitHub, Azure DevOps, Jira, Linear, ServiceNow, Zendesk, and FreeScout are `PRESETS` — host, prefixes, scope kind, and operation templates — and adding one writes a normal connector row. Email, SIEM, and read-only SQL are separate kinds, not presets. A third party can install a **signed adapter manifest** (migration `0160`) that becomes the same kind of REST row; it cannot name a non-REST transport, a capability, a credential, an assignment, or a policy, and every call is still gated. There is no vendor SDK or vendor-specific request builder. A deployment with no software development adds no connector and no tool is offered. |

## The four decisions, and why

**1. Where the role question lives.** `aerie_policy::tools::risk_of` classes a **tool**, and ADR 0047
forbids a role from deciding what a tool may do. "Only the integrator holds external write tokens" is
therefore satisfied by the token, not by the role: a connector with a `write_credential` is offered for
a write only to a bot that `connector_assignments` gives `may_write`. The sentence to keep is **the
role is a label and the assignment is the authority**. There is no `if role == ...` anywhere in this
path, and a test (`an_assignment_grants_a_write_and_a_role_grants_nothing`) pins it.

**2. The credential.** A connector stores `secret://<provider>/<path>`, `lease://<id>`, or a bare vault
entry name, validated by the lab's grammar (`lab::validate_secret_ref`) and, for `secret://`, by
`secrets::parse_reference`. The value is resolved at the moment of the call, sent in an `Authorization`
header, and never stored. A URL carrying a credential-shaped parameter (`api_key`, `token`, `sig`, …)
is refused, the credential's own reference in the query is refused (percent-encoded or not), and
`redact` replaces the header value in the log with the reference.

**3. Serialisation and pacing.** The queue is a small table, not the job machinery. A job sends an
argument vector to a **machine** and an agent runs it; a connector call is the hub making one HTTP
request with no agent and nothing to schedule. Reusing the job table would mean a second dispatcher and
rows no agent could run. One rule — one `running` row per connector — is the whole of the
serialisation, and the same table is the log. A rate limit is counted from those rows, so it survives a
restart and is shared by two hubs on one database, which a token bucket in a process is not.

**4. The deny list beats the allow list.** Checked first, by host and by path prefix, case-insensitively,
with the entry and its note in the refusal. A host that is a **literal** private, loopback, link-local,
or unspecified address is refused unless the connector is explicitly `allow_private`; a **name** is
resolved just before the connection and refused if any address is private, because
`169.254.169.254` is exactly what a name is for. The remaining window between the lookup and the
connect is named in the code: closing it means pinning an address, and the connector's single-host
scope is what narrows it.

## What is not built

- Richer vendor behaviour above the HTTP API: pagination, rate-limit backoff per vendor, webhook
  registration, and field mapping. The built-in presets declare the calls; they do not add a vendor
  SDK or a vendor-specific response model.
- An SMTP **receive** path and an IMAP **delete**. Email sends through SMTP and reads through IMAP;
  neither path stores a message, and an IMAP read never deletes one.
- A SQL write, a second SQL statement, and a connection string from a row. The statement is one
  read query from the operator, the connection string is a resolved secret, and the read is bounded.
- A syslog read and a syslog TLS stream. A SIEM transport is one UDP datagram per event.
- Richer vendor behaviour above the HTTP API, as the bullet above says. A signed adapter manifest
  declares calls; it does not add a vendor SDK or a field mapper.
- An **MCP plugin tool** appearing as a connector adapter. ADR 0052's plugin-tool path is built:
  a signed MCP plugin whose row is `installed` and whose handshake recorded tools contributes those
  tools to the assistant's catalogue, and every call is an R2 card through the ordinary gate. That
  path is separate from the signed **REST adapter** path above, which installs data over the
  reviewed REST connector and reaches it through `connector_read` / `connector_write`. Neither path
  gives a plugin a connector credential or a capability row.
- Webhooks **out**: a webhook is inbound, and this build receives them through
  [`crates/hub/src/hooks.rs`](../../crates/hub/src/hooks.rs). `Op::Webhook` is named and refused by
  the outbound path with a sentence.

### The response schema

A `response_schema` is JSON Schema **draft 2020-12**, checked by the `jsonschema` crate through
[`crates/hub/src/schema.rs`](../../crates/hub/src/schema.rs). The whole draft is available:
`type`, `required`, `properties`, `items` and `prefixItems`, `enum` and `const`,
`allOf`/`anyOf`/`oneOf`/`not`, numeric and string bounds, `pattern`, `additionalProperties`,
`contains`, and the rest. [ADR 0061](../decisions/0061-a-response-uses-a-real-json-schema-validator.md)
records the decision.

A schema without `$schema` is read as draft 2020-12. A schema that names another draft is refused
when it is written, rather than read under the wrong rules. A local `$ref` into `$defs` works. A
`$ref` to another HTTP or file document is **not** fetched, because the hub does not read a schema
from the network; such a schema is refused at write time. `format` is an annotation in 2020-12 and
is not asserted. An unknown keyword is an annotation and is ignored.

A malformed schema is refused when the connector or adapter is written, so a typo is a sentence at
the desk. A response that does not match is a failed request naming the path, such as
`$.items[0].id`. These are two distinct sentences: one says the schema is not JSON or not a valid
2020-12 schema, and the other says the answer does not match.

An empty schema accepts. An empty string means "no check" and the body need not be JSON. An empty
object `{}` accepts every JSON value, as the draft says.

## Using one

A person, once, in the store:

```rust
aerie_store::connectors::add(pool, &NewConnector {
    name: "issues",
    scope_kind: "project",
    scope_id: "aerie",
    host: "api.example.com",
    port: 443,
    path_prefixes: "/repos/aerie/issues",
    request_template: "/repos/aerie/issues/{number}",
    response_schema: r#"{"required":["number","state"]}"#,
    credential: "secret://ci/api-read",
    write_credential: "secret://ci/api-write",
    allow_private: false,
    allow_delete: false,
    rate_limit: 30,
    rate_window: 60,
    created_by: Some("the owner"),
}).await?;
aerie_store::connectors::assign(pool, "issues", "Integrator", true, true, Some("the owner")).await?;
```

Then a bot calls `connector_read` with `{"connector":"issues","op":"read","values":{"number":"7"}}`,
and the integrator calls `connector_write` with `{"connector":"issues","op":"create","body":"…"}` and
answers a card. When an adapter names several operations, pass `operation` instead of `op`, for
example `{"connector":"github","operation":"comment","values":{"owner":"aerie","repo":"aerie","number":"7"},"body":"…"}`;
the stored operation's method and template build the request, and its semantic `op` still selects
the write credential, queue, and card.

## Evidence

Store (`crates/store/src/connectors.rs`):
`the_deny_list_beats_the_allow_list_and_the_refusal_names_the_entry`,
`a_prefix_matches_on_a_segment_boundary_and_case_insensitively`,
`a_target_outside_the_connectors_scope_is_refused`,
`a_private_address_needs_the_connector_to_say_so`,
`a_credential_is_a_reference_and_a_value_is_refused`,
`a_credential_in_a_url_query_string_is_refused`,
`a_path_value_cannot_escape_the_template`,
`an_assignment_grants_a_write_and_a_role_grants_nothing`,
`a_write_assignment_on_a_connector_with_no_write_credential_is_refused`,
`writes_queue_serialise_and_are_rate_limited_naming_the_bound`,
`a_write_stores_the_request_the_response_the_status_and_the_id`,
`the_operations_name_the_interface_and_the_retry_rule`,
`an_adapter_can_declare_several_named_operations_and_the_row_keeps_them`,
`a_legacy_single_template_still_loads_as_the_interface_operations`,
`every_declared_operation_is_checked_against_the_deny_list_and_the_scope`,
`the_built_in_presets_name_real_hosts_and_http_operations`,
`the_sql_transport_refuses_a_write_statement_at_the_desk`,
`a_sql_connector_requires_a_secret_reference_and_a_read_statement`,
`each_transport_kind_names_its_protocol_and_its_readiness`.

Store (`crates/store/src/connector_adapters.rs`):
`an_unknown_field_is_refused`, `an_unknown_transport_is_refused`,
`a_manifest_is_a_rest_adapter_only`, `a_duplicate_or_malformed_operation_is_refused`,
`a_bad_host_or_prefix_is_refused`,
`the_hash_ignores_the_signature_fields_and_changes_with_content`,
`a_signed_hash_verifies`.

Schema (`crates/hub/src/schema.rs`):
`a_valid_instance_passes`, `a_missing_required_key_fails_and_the_sentence_names_it`,
`a_wrong_type_fails_and_the_sentence_names_the_path`,
`a_nested_object_and_an_array_item_are_checked`, `an_empty_schema_accepts_everything`,
`a_malformed_schema_and_a_mismatch_have_distinct_sentences`,
`a_malformed_schema_is_refused_at_write_time`, `the_full_draft_is_used_not_a_subset`,
`matches_is_the_subtask_check`.

Hub (`crates/hub/src/connector.rs` and `crates/hub/src/tools.rs`):
`a_read_reaches_a_loopback_server_and_the_row_stores_the_answer`,
`a_credential_is_sent_in_a_header_and_never_stored_in_the_log`,
`a_denied_host_is_refused_before_a_connection_is_opened`,
`a_target_outside_the_connectors_scope_is_refused_before_a_connection`,
`a_write_is_sent_once_and_a_read_is_retried_once`,
`a_read_is_retried_once_when_the_first_attempt_fails`,
`a_delete_needs_the_connector_to_allow_it`,
`a_response_schema_checks_the_body_before_the_row_is_done`,
`a_webhook_is_inbound_and_this_module_never_sends_one`,
`the_requests_log_is_appended_through_the_workspace_and_never_rewritten`,
`a_connector_write_needs_an_assignment_and_then_a_person`,
`a_named_non_default_operation_uses_its_method_and_the_write_credential`,
`a_named_operation_outside_the_scope_is_refused_before_a_connection`,
`the_route_lists_presets_and_adds_one_without_a_network_call`.

Hub (`crates/hub/src/connector_adapters.rs`):
`a_signed_adapter_installs_as_an_ordinary_connector_row`,
`an_installed_adapter_grants_no_assignment_and_the_scope_and_deny_list_still_apply`,
`a_bad_signature_is_refused_and_writes_nothing`,
`an_unknown_key_is_refused_and_writes_nothing`,
`an_adapter_edited_after_signing_is_refused_and_writes_nothing`,
`a_pinned_hash_that_does_not_match_is_refused`,
`an_installed_adapter_lists_and_removes_cleanly`.

Hub (`crates/hub/src/connector_transports.rs`):
`a_read_query_maps_rows_and_a_write_statement_is_refused`,
`a_sql_connector_with_no_connection_string_names_it_before_a_socket`,
`a_mail_header_with_a_line_break_is_refused`,
`a_mail_message_carries_the_headers_and_a_utf8_body`,
`a_syslog_event_above_the_cap_is_refused`,
`one_syslog_event_reaches_a_loopback_listener`,
`the_sql_statement_check_is_the_same_one_the_store_uses`.

Every send is against a loopback server, a loopback UDP socket, or a local SQLite file in the same
process or a temporary directory. No test resolves or reaches a public name, so the suite runs on a
machine with no network. The SMTP and IMAP protocol halves are covered by the existing
`crates/hub/src/smtp.rs` and `crates/hub/src/imap.rs` tests; the connector tests cover message
building and the refusal rules, not a live mail server.
