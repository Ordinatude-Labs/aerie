# Connectors

Status: built, except where this page says otherwise (§7.49.291). A connector is the core's generic
way to reach somebody else's system. It is **not** a GitHub integration, and nothing about GitHub,
Jira, Azure DevOps, or mail is compiled into it: a connector is a row naming a host, a path template,
and a credential **reference**, and a tool that makes one request through it.

Parent: [docs/README.md](../README.md). Decision: [ADR 0047](../decisions/0047-phase-7-is-resumed.md).

## Setting one up

`aerie-hub connector add <name> --scope-kind project --scope-id <name> --host <host> --port 443 \
  --path /repos --template '/repos/{owner}/{repo}/issues' --credential <vault-name>` creates the row.
`connector assign <name> --bot <bot> [--write]` is the authority: the role is a label and this row is
what the tools read. `connector deny <kind> <value> --note <sentence>` refuses a target before any
call, and `connector list` prints the connectors and the deny list. Settings' connector panel is not
built; the route `GET`/`POST /connectors` is what a later panel will read.

## The specification, bullet by bullet

§7.15, "External integrations (optional adapters)", is the specification. Each bullet is answered
with what is in this build, or with an honest sentence saying it is not.

| Bullet | Answer |
|---|---|
| A generic connector interface: read, query, create, update, delete, webhook. | **Built.** `aerie_store::connectors::Op` is those six names; `parse` refuses anything else. Read and query are `GET`, create is `POST`, update is `PUT`, delete is `DELETE`. Webhook is the one operation that is **inbound** — see its row below. |
| The first connector is a generic HTTPS/REST one: a request template, a response schema, a credential reference. | **Built.** `connectors` (migration `0123`) holds `request_template` (`/repos/{project}/issues/{number}`), `response_schema`, and `credential` / `write_credential`. The transport is [`crates/hub/src/http.rs`](../../crates/hub/src/http.rs): TLS with the public roots for every non-loopback host, a connect and read timeout, and a response cap. A plaintext remote target cannot be expressed. |
| Every connector is scoped to an environment, project, board, queue, or system. A connector cannot reach a target outside its scope. | **Built.** `scope_kind` is one of those five; the connector has **one host and one port** and a newline-separated list of path prefixes. `connectors::authorise` refuses a different host, and a path outside every prefix, before a request is built. A `{name}` value may not contain `/`, `?`, `#`, `..`, a space, or a control character, so a value cannot grow a new path segment after the check. |
| A hard deny list covers hosts, organizations, projects, repositories, mailboxes. A denied target is refused before the request is made. | **Built.** `connector_deny` is hub-wide and is checked **first**: a host on the list is refused even when the connector allows it, and the refusal names the entry and its note. Hosts match themselves and their subdomains; paths match by prefix on a segment boundary; an organization, project, repository, or mailbox matches the connector's scope id or any path segment. Matching is case-insensitive. |
| Only the `integrator` role holds external write tokens. Other bots ask the integrator. | **Built, as an assignment and not a role check.** ADR 0047: a role never grants a capability and no code path may read a role when it decides what a tool may do. So the **token** is what is integrator-scoped: `connector_assignments` gives a bot `may_read` / `may_write` on one connector, and `connector_write` refuses a bot with no `may_write` row **before** a card is raised, telling it to ask the integrator. The `integrator` role is a label a squad gives a bot; `connector_assignments` is the authority, and no function in `crates/store/src/connectors.rs` takes a role. |
| Reads are allowed by role. Writes are queued, serialized, rate-limited, and logged in `requests.md`. | **Built.** A read needs a read (or write) assignment and is R1 — no card. A write is a row in `connector_requests` in state `queued` **before** the request, exactly one row per connector may be `running`, so two writes never overlap; the tool waits its turn in a bounded 30-second loop and names the queue when it gives up. Pacing is counted from the finished and attempted rows inside `rate_window`; a refusal names `rate_limit` and `rate_window` (`Busy`). A write appends one line to the squad workspace's `requests.md` through `squad_workspace::write` — the lock and the append-only rule are that function's, and nothing appends behind it. |
| A publish, merge, close, delete, send, or policy change requires a human approval bound to the exact action — the same gate as a host command. | **Built for every write, and a delete is narrower still.** `connector_write` is R2 in `aerie_policy::tools::risk_of`; it goes through `Gate` with an action of `{connector, op, path, body-hash}`, so a grant for one publish does not authorise the next. A delete additionally needs `allow_delete` on the connector, which is off by default and refused with a sentence. There is no connector setting that replaces the card. |
| The integrator retries only idempotent reads. Writes are never retried blindly. | **Built.** `Op::retryable` is true for read and query only; the transport tries a read twice and a create, update, or delete once, and the row records `idempotent`. A failed write is `failed` with its reason and is not re-sent. |
| Every external write stores the request, the response, the status, and the request id. | **Built.** `connector_requests` holds the redacted request text, the response body, the HTTP status, and the row's own `id` — which is the request id the tool reports and the id a line in `requests.md` carries. The credential's **reference** replaces the header value in the log, never the value. |
| No adapter is hardcoded; a deployment that does no software development uses a different connector or none. | **True of the code, with one adapter shipped.** `kind` is a column, `rest` is the only value this build writes, and there is no GitHub, Jira, Azure DevOps, mail, SIEM, or SQL code anywhere in the connector path. A deployment with no software development adds no connector and no tool is offered. **Not built:** the other adapters §7.15 names, and the plugin/signed-package mechanism; an adapter in this build is code, and the guide says so. |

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

- The optional adapters: GitHub, Azure DevOps, Jira, Linear, ServiceNow, FreeScout or Zendesk, email,
  SIEM, and a read-only SQL connector. The REST connector reaches any of those systems through their
  HTTP API; the richer behaviour above the API is not written.
- An adapter as a **plugin** with a declared capability list, a scoped credential, and a signed
  package. `kind` is a column so a later adapter is a row and not a schema change, but a third-party
  adapter is not loadable in this build.
- Webhooks **out**: a webhook is inbound, and this build receives them through
  [`crates/hub/src/hooks.rs`](../../crates/hub/src/hooks.rs). `Op::Webhook` is named and refused by
  the outbound path with a sentence.
- A full JSON Schema check of a response. `response_schema` is checked against the subset below; it
  is not a validator, and the ignored keywords are named rather than implied.

### The response-schema subset

| Keyword | Meaning |
|---|---|
| `type` | `object`, `array`, `string`, `number`, `integer`, `boolean`, `null`, a word or an array of words. `integer` is a number with no fractional part. |
| `required` | On an object: each named key must be present. |
| `properties` | Each present key is checked against its subschema. |
| `items` | Each array element is checked against the subschema. |

Ignored, and never an error: `$ref`, `enum`, `format`, `allOf`/`oneOf`/`anyOf`,
`additionalProperties`, numeric bounds, and tuple-form `items`. A malformed schema (an unknown
`type`, a `required` that is not an array of names, a `properties` or `items` that is not an object)
is refused when the connector is created, so a typo is a sentence at the desk; a response that does
not match is a failed request naming the path, such as `$.items[0].id`.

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
answers a card.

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
`the_operations_name_the_interface_and_the_retry_rule`.

Hub (`crates/hub/src/connector.rs` and `crates/hub/src/tools.rs`):
`a_read_reaches_a_loopback_server_and_the_row_stores_the_answer`,
`a_credential_is_sent_in_a_header_and_never_stored_in_the_log`,
`a_denied_host_is_refused_before_a_connection_is_opened`,
`a_target_outside_the_connectors_scope_is_refused_before_a_connection`,
`a_write_is_sent_once_and_a_read_is_retried_once`,
`a_read_is_retried_once_when_the_first_attempt_fails`,
`a_delete_needs_the_connector_to_allow_it`,
`the_response_schema_checks_the_keys_it_requires`,
`a_webhook_is_inbound_and_this_module_never_sends_one`,
`the_requests_log_is_appended_through_the_workspace_and_never_rewritten`,
`a_connector_write_needs_an_assignment_and_then_a_person`.

Every send is against a loopback server in the same process. No test resolves or reaches a public
name, so the suite runs on a machine with no network.
