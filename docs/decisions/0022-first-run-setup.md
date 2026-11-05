# 0022: A hub with no owner prints a one-time token, and a page takes the rest

Status: accepted (Phase 3/4 boundary), built in §7.49.177. The empty-key limitation in the
consequences was fixed in §7.49.183: a loopback provider may now have no key, and a remote one is
refused where it is added.

Parent: [docs/README.md](../README.md).

## Context

A hub with no owner serves nothing. Making one useful used to take three facts from the
documentation and two commands in the right order: `aerie-hub store init --owner … --password-stdin`
for the account, and `AERIE_BASE_URL` / `AERIE_MODEL` / a key on standard input for the model
endpoint. The provider table has existed since migration `0066` and the wizard is the first thing
that writes it from outside the command line.

The awkward part is *when* it runs. The page has to be reachable before the hub has an account,
which means it cannot be protected by an API key, and any person who can reach the port can reach
the page. That is the decision this record takes.

## Decision

**The hub prints a token while it has no owner, and only then.**

- At startup, if `setup::status` says there is no owner and `--api-bind` is set, the hub issues a
  first-run token and prints it with the address: `Open http://<bind>/setup and paste this token`.
- The token is one row in `setup_tokens` with `purpose = 'first-run'`, stored as its SHA-256. It is
  single use, it lives five minutes, and a hub that already has an owner prints nothing at all.
- `GET /setup` says whether the wizard is open. It carries no secret.
- `POST /setup` takes the owner name, the password, an optional workspace name, and an optional
  model provider — name, kind, base URL, models, and key. It requires `X-Aerie-Setup-Token`.
- The route checks everything that does not need a write **before** it spends the token, so a
  mistyped endpoint costs a correction and not a restart. The token is then spent, and only then is
  anything written: the owner and workspace through `bootstrap_owner`, and the installation's
  provider through `providers::add` with a credential sealed by the hub's master key.
- Once the hub has an owner the route refuses with `403` whatever token is presented: this is one
  page in a hub's life, not a second way in.
- The provider the wizard writes is what the hub answers with after a restart. An environment
  setting still wins, because a person who set it did so on that command.

## Consequences

- Whoever can read the hub's terminal can set it up, and nobody else can. That is the same trust
  the command line had, moved into a page so the endpoint and the credentials are typed in one
  place with validation instead of three.
- The token is printed, not stored: a restart while the hub is still unowned issues a new one, and
  the old row expires in five minutes.
- A hub on a public interface with no owner is reachable by anybody who can open the port, but they
  can do nothing without the token. The window is a first start, and the fix is to set the hub up.
- The wizard can be completed without a provider, because a hub that serves the interface, the
  agents, and the webhooks is a real deployment. Every model request then says it has no provider.
- An empty API key is refused by `aerie_llm::Config::validate`, so a provider that needs no key —
  a local Ollama behind nothing — is not expressible today. That is a limitation of the chat path
  and not of the wizard, and it is recorded in the Phase row rather than hidden.

## Alternatives considered

- **A first-run page with no token.** Rejected: it would let anybody who reaches the port create the
  owner account, which is the whole hub.
- **The installer only.** Rejected: the hub runs in containers and packages that do not all use the
  installer, and a wizard reachable from the running process covers every deployment.
- **A token written to a file in the data directory.** Rejected: the file has to be found, and its
  mode and owner become another thing to get right. The terminal is where the operator is.
- **Writing the provider without a restart.** Rejected for now: the chat path takes its endpoint
  once at startup, which is what the environment variables did, and changing that is a live-reload
  design of its own. §7.49.184 makes the consequence visible instead: `GET /admin/status` carries
  the provider the process uses beside the one the store holds, and the page says when they differ.

## References

- Plan [§7.49.177](../plan/implementation-plan.md#749177-the-first-run-that-took-three-commands)
- [Install](../operations/install.md), [ADR 0019](0019-model-providers-and-grants.md),
  [ADR 0021](0021-provider-setup-token.md)
- `crates/hub/src/setup.rs`, `ui/src/views/SetupView.vue`, migration `0083`
