# Connecting a client

Status: draft.

The hub serves an OpenAI-compatible API, so a client that speaks the OpenAI
protocol can send prompts to the fleet. This page gives the settings to paste and
states the three places where the surface is narrower than the OpenAI one.

Parent: [docs/README.md](../README.md).
Design source: [Phase 5](../plan/implementation-plan.md#phase-5-openai-compatible-api).

## Before a client can connect

Three commands, in this order.

```console
$ export AERIE_BASE_URL=https://api.provider.example/v1
$ export AERIE_MODEL=<the provider's model name>
$ printf '%s' "$PROVIDER_KEY" | aerie-hub provider test
```

`provider test` sends one request with the key on standard input, so the key is
not in the environment and not in the process list. A provider base URL that is
not `https` is refused unless it is loopback, because a plaintext key crosses
every hop.

Then issue a key for a client and serve the API:

```console
$ aerie-hub apikey new --label "continue on the laptop"
aer_...
$ aerie-hub api --bind 127.0.0.1:8790
```

The token prints once. Only its hash is stored, so a lost token is replaced and
not recovered.

## The settings

| Setting | Value |
|---|---|
| Base URL | `http://127.0.0.1:8790/v1` |
| API key | The `aer_` token from `apikey new` |
| Model | `aerie`. The name in a request is ignored and the configured provider model is used |
| Routes | `POST /v1/chat/completions`, `GET /v1/models`, `GET /v1/models/aerie`, `POST /v1/embeddings` |
| Health | `GET /healthz` takes no key |

The listener is loopback by default. A bind on any other address requires TLS
**and a client certificate authority**, so the API speaks mutual TLS off loopback:
an OpenAI SDK client that cannot present a client certificate cannot reach it
directly.

Loopback is not owner authentication. A listener the command line started
(`aerie-hub api`, or `serve --api-bind`) has no window secret, so a request from
`127.0.0.1` grants nothing: loopback owner routes such as `/providers`,
`/privileges` and `/window/*` are off, and `/v1/chat/completions` needs its API
key like any other caller. A local reverse proxy — Tailscale Serve, nginx, or an
SSH forward — also reaches the hub from loopback and gets no owner authority from
that hop. Only the desktop window that started its embedded hub holds the
per-launch secret that unlocks the owner routes and keyless chat (ADR 0069).

To reach the API from another machine, either run the hub with mutual TLS on a
reachable address or put it behind a proxy that terminates TLS and point the
client at that; the client still sends the `aer_` API key. A Tailscale Serve
mapping in front of the loopback listener can carry API-key requests, but it
does not make tailnet clients owners of the hub.

Some clients want a key to be tested on a models list. `GET /v1/models` answers
one entry, `aerie`, so a client that lists models sees one.

## What a client will and will not get

| Feature | State |
|---|---|
| Non-streaming completions | Works. The reply is one message |
| `stream: true` | Works. The answer is server-sent events, split into 200-character pieces on character boundaries and ended with `[DONE]`. The reply is complete before it is split, so the pieces are not tokens |
| `tools` | A request that carries tools answers one `aerie_run` tool call when the planner gate allows it, and one sentence of content when it refuses. **Execution does not happen through the API**: run the proposal with `aerie-hub plan --execute` |
| `usage` | Present, and it is the provider's own count. A provider that reports no usage gives zeros, which the page states rather than estimating. A streamed reply carries no `usage`, because the hub does not read `stream_options` |
| `X-Project` | Read. It attributes the request, and a project with a daily budget refuses with `402` once that budget is spent — in both API modes. A key bound to a project may not name another. See [projects.md](projects.md) |
| `X-Aerie-Machines` | Read on the planner path: a key with a machine scope cannot reach another machine. A pass-through request runs nothing on a machine, so there the header has nothing to narrow |
| Per-key rate limit | 60 requests a minute per key by default, with `aerie-hub api --requests-per-minute N` to change it and `0` to turn it off. A key over the limit gets `429` and does not reach the provider |
| Request body size | 1 MiB. A larger body gets `413` in the OpenAI error shape |
| Other methods on a route | `405` |

The rows that matter when a key is handed to a colleague are the two scoping ones. A key
reaches exactly the models and machines its own scopes allow, and its project's budget applies to
what it spends; the fleet-wide power a key would have without them is the reason a leaked key is
a serious event and not an inconvenience.

## Error shapes

Every refusal uses the OpenAI envelope:

```json
{ "error": { "message": "…", "type": "…", "code": "…" } }
```

A wrong or revoked key answers `401` with `the API key is not valid`, and a request
with no `Authorization` header answers `401` with `the API key is missing`. Each request
writes one `api.request` audit row with the route, the key hint, the user, the
status, and the input byte count — never the prompt, the reply, or the key.

## A request without a client

```console
$ curl -s http://127.0.0.1:8790/v1/chat/completions \
  -H "Authorization: Bearer $AERIE_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"aerie","messages":[{"role":"user","content":"what is the load on the fleet?"}]}'
```

CORS is off unless an origin is listed with `aerie-hub api --allow-origin`, so a
browser client on a development server needs that flag and a server-side client
does not.

## What is not written yet

This page names no product-specific settings for Cline, Continue, or Open WebUI
beyond the table above. Each of those clients asks for a base URL, a key, and a
model name, and the table gives all three; anything beyond that would be a claim
about a client version that this workspace cannot run.

## A tool call that needs an approval

A tool call from an API client is a proposal. When the proposal is destructive the hub does not
run it and does not simply refuse it: it records a request and tells the client where to watch.

1. `POST /v1/chat/completions` with `tools` answers `finish_reason: "stop"` and one sentence of
   content naming `GET /v1/approvals/<id>`.
2. The owner approves the exact command:

   ```bash
   aerie-hub --data-dir /var/lib/aerie approve --machine <id> -- rm -rf /opt/data/build
   ```

3. `GET /v1/approvals/<id>` with the same key answers `pending`, `approved`, or `expired`. The
   body holds the machine and the argument vector, so a client can show what it asked for.
4. On `approved` the client calls the tool again with the same arguments. The second call runs
   the command, and the grant is spent.

`approved` means a grant exists for that exact machine and command. It does not mean the command
ran: running it is what spends the grant, and a second run needs a second approval.

The request waits fifteen minutes. A request that expires answers `expired`, and the client
needs a new proposal.

## Pass-through mode

`aerie-hub api --pass-through` makes the listener a proxy: `POST /v1/chat/completions` is
forwarded to the provider the hub is configured with, under the hub's key, and the answer comes
back with the provider's status and body. The body is unchanged, so a client's own tools and its
`stream` flag reach the provider as written.

| Property | Value |
|---|---|
| Provider | The one the hub is configured with. A key never selects a destination (ADR 0013) |
| Credential the provider sees | The hub's provider key. The client's key is not forwarded |
| Tools | The provider's, not the hub's — a pass-through request bypasses the tool gate |
| Streaming | Streamed. `stream: true` reaches the client as the provider sends it, with chunked framing and `text/event-stream` |
| No provider configured | `500` with the reason |

A streamed reply is the provider's bytes, not the hub's: the hub waits for the provider's
status, then writes each read to the client as it arrives. It removes the provider's chunk sizes
and frames the reply itself, so a client's own SSE reader works unchanged. A client that closes
the connection ends the request, and the hub stops reading the provider.

Use it when a client needs its own prompts and tools and you accept that the hub is not gating
them. Use the hub's own path when you want the policy or the approval flow.
